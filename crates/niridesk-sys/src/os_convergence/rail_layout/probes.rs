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
//!   - `SysfsThermal` shares one query-filtered reading per class entry and polling cycle.
//!   - `FileText` rejects relative paths, `..`, symlinks (`O_NOFOLLOW`), and paths outside
//!     allowlisted runtime/state/sysfs directories.
//!   - `LocalTcpPort` connects strictly to loopback `127.0.0.1` with a `200ms` timeout.

mod files;
mod thermal;

use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::cmd_env::{SessionEnvScope, sanitized_std_command};
use crate::fs_safe;

use super::config::{
    DeclarativeProbeKind, DeclarativeStatusCapsule, MAX_CAPSULE_PROBE_BYTES, RailLayoutConfig,
    is_valid_systemd_unit, sanitize_single_line,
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
    pub detail: RailProbeDetail,
}

/// Keep probe results independent of locale. A language switch can redraw
/// existing readings without polling hardware or contacting systemd again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RailProbeDetail {
    Port(u16),
    Service {
        unit: String,
        user: bool,
        state: RailUnitState,
    },
    Temperature {
        source: String,
        degrees: i16,
        threshold: i16,
    },
    MissingSensor(String),
    File(Option<String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RailUnitState {
    Active,
    Inactive,
    Failed,
    Starting,
    Stopping,
    Reloading,
    Unknown,
    Invalid,
    Skipped,
    Timeout,
    Unavailable,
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

fn probe_systemd_unit(unit: &str, user_bus: bool) -> RailUnitState {
    if !is_valid_systemd_unit(unit) {
        return RailUnitState::Invalid;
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
        return RailUnitState::Unavailable;
    };

    let out = match crate::polkit::run_command_output_bounded_sync(
        cmd,
        SYSTEMCTL_TIMEOUT,
        MAX_CAPSULE_PROBE_BYTES,
        "systemctl",
    ) {
        Ok(out) => out,
        Err(crate::polkit::PkexecError::TimedOut { .. }) => {
            return RailUnitState::Timeout;
        }
        Err(_) => return RailUnitState::Unavailable,
    };
    unit_state(out.status.success(), &out.stdout)
}

fn unit_state(success: bool, stdout: &[u8]) -> RailUnitState {
    match stdout.trim_ascii() {
        b"active" if success => RailUnitState::Active,
        b"inactive" => RailUnitState::Inactive,
        b"failed" => RailUnitState::Failed,
        b"activating" => RailUnitState::Starting,
        b"deactivating" => RailUnitState::Stopping,
        b"reloading" => RailUnitState::Reloading,
        b"unknown" => RailUnitState::Unknown,
        _ => RailUnitState::Unavailable,
    }
}

/// Evaluate a single declarative status capsule with injectable roots for deterministic testing.
pub fn evaluate_declarative_capsule_in(
    cap: &DeclarativeStatusCapsule,
    sysfs_root: &Path,
    allowed_file_roots: &[PathBuf],
    allow_systemctl: bool,
) -> EvaluatedRailCapsule {
    let readings = thermal::Readings::capture(sysfs_root, [cap]);
    evaluate(cap, allowed_file_roots, allow_systemctl, &readings)
}

fn evaluate(
    cap: &DeclarativeStatusCapsule,
    allowed_file_roots: &[PathBuf],
    allow_systemctl: bool,
    readings: &thermal::Readings,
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
                detail: RailProbeDetail::Port(*port),
                label,
                active,
                warn: false,
            }
        }
        DeclarativeProbeKind::SystemdUnit { unit, user_bus } => {
            let state = if allow_systemctl {
                probe_systemd_unit(unit, *user_bus)
            } else {
                RailUnitState::Skipped
            };
            let active = state == RailUnitState::Active;
            let text = if active {
                format!("{label} ●")
            } else {
                format!("{label} ○")
            };
            EvaluatedRailCapsule {
                id: cap.id.clone(),
                text,
                detail: RailProbeDetail::Service {
                    unit: sanitize_single_line(unit, 128),
                    user: *user_bus,
                    state,
                },
                label,
                active,
                warn: false,
            }
        }
        DeclarativeProbeKind::SysfsThermal { zone_name, warn_c } => {
            if let Some((deg_c, source)) = readings.peak(zone_name) {
                let warn = deg_c >= *warn_c;
                let text = format!("{label} {deg_c}°");
                EvaluatedRailCapsule {
                    id: cap.id.clone(),
                    text,
                    detail: RailProbeDetail::Temperature {
                        source: sanitize_single_line(source, 64),
                        degrees: deg_c,
                        threshold: *warn_c,
                    },
                    label,
                    active: true,
                    warn,
                }
            } else {
                EvaluatedRailCapsule {
                    id: cap.id.clone(),
                    text: format!("{label} --"),
                    detail: RailProbeDetail::MissingSensor(sanitize_single_line(zone_name, 48)),
                    label,
                    active: false,
                    warn: false,
                }
            }
        }
        DeclarativeProbeKind::FileText { path, max_chars } => {
            let max_c = usize::from((*max_chars).clamp(1, 12));
            if let Some(line) = files::read(path, allowed_file_roots) {
                let snippet = sanitize_single_line(&line, max_c);
                let text = if snippet.is_empty() {
                    format!("{label} --")
                } else {
                    sanitize_single_line(&format!("{label} {snippet}"), 16)
                };
                EvaluatedRailCapsule {
                    id: cap.id.clone(),
                    text,
                    detail: RailProbeDetail::File((!snippet.is_empty()).then(|| snippet.clone())),
                    label,
                    active: !snippet.is_empty(),
                    warn: false,
                }
            } else {
                EvaluatedRailCapsule {
                    id: cap.id.clone(),
                    text: format!("{label} --"),
                    detail: RailProbeDetail::File(None),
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
    let cfg = cfg.sanitized();
    let enabled = cfg.capsules.iter().filter(|cap| cap.enabled);
    let readings = thermal::Readings::capture(Path::new("/sys"), enabled.clone());
    enabled
        .filter_map(|cap| {
            let res = evaluate(cap, &allowed, true, &readings);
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

    #[test]
    fn unit_state_does_not_trust_empty_or_failed_output() {
        assert_eq!(unit_state(false, b"active\n"), RailUnitState::Unavailable);
        assert_eq!(unit_state(true, b"active\n"), RailUnitState::Active);
        assert_eq!(unit_state(false, b"inactive\n"), RailUnitState::Inactive);
        assert_eq!(unit_state(false, b""), RailUnitState::Unavailable);
        assert_eq!(unit_state(false, b"error"), RailUnitState::Unavailable);
    }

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
        assert_eq!(
            user_args,
            vec!["--user", "is-active", "--", "pipewire.service"]
        );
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
}
