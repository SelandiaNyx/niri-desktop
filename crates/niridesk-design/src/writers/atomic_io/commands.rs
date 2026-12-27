//! Bounded, kill-on-timeout external helper command execution for `writers::atomic_io`.
//!
//! Enforces strict absolute executable resolution (rejecting relative paths, `..`, leading `-`,
//! and control/NUL bytes), `env_clear()` with a minimal validated environment allowlist, null
//! stdio, and adaptive bounded wait with kill+reap on expiry.

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const SANITIZED_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/bin:/usr/sbin:/bin";
const MAX_BOUNDED_COMMAND_TIMEOUT: Duration = Duration::from_secs(3600);

/// Outcome of running a short-lived optional desktop helper via [`run_command_status_bounded`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BoundedCommandOutcome {
    Exited(ExitStatus),
    NotFound,
    TimedOut,
    IoError,
}

fn has_control_byte(bytes: &[u8]) -> bool {
    bytes.iter().any(|&b| b < 0x20 || b == 0x7f)
}

fn is_safe_abs_path(val: &OsStr) -> bool {
    let bytes = val.as_bytes();
    // Split raw bytes because `Path::components()` normalizes away non-leading `CurDir` (`/./`, `/.`).
    bytes.starts_with(b"/")
        && !has_control_byte(bytes)
        && !bytes
            .split(|&b| b == b'/')
            .any(|seg| seg == b"." || seg == b"..")
}

fn is_safe_dbus_addr(val: &OsStr) -> bool {
    let bytes = val.as_bytes();
    !bytes.is_empty()
        && !bytes.iter().all(u8::is_ascii_whitespace)
        && !has_control_byte(bytes)
}

fn is_executable_file(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
}

/// Resolve `program` to a validated absolute executable path.
///
/// Rejects empty names, `.`, `..`, leading `-`, control/NUL bytes, and relative paths containing
/// `/`. Bare binary names are searched only across validated absolute non-`.`/non-`..` entries of `path_var`.
pub(super) fn resolve_strict_executable(
    program: &str,
    path_var: Option<&OsStr>,
) -> Option<PathBuf> {
    if program.is_empty()
        || program == "."
        || program == ".."
        || program.starts_with('-')
        || has_control_byte(program.as_bytes())
    {
        return None;
    }
    if program.starts_with('/') {
        let candidate = Path::new(program);
        if !is_safe_abs_path(candidate.as_os_str()) || !is_executable_file(candidate) {
            return None;
        }
        return Some(candidate.to_path_buf());
    }
    if program.contains('/') {
        return None;
    }
    let path_var = path_var?;
    std::env::split_paths(path_var).find_map(|dir| {
        if dir.as_os_str().is_empty() || !is_safe_abs_path(dir.as_os_str()) {
            return None;
        }
        let candidate = dir.join(program);
        is_executable_file(&candidate).then_some(candidate)
    })
}

/// Clear inherited environment variables and apply a minimal validated allowlist suitable for
/// desktop session helpers (e.g. `fcitx5-remote`, `gsettings`).
pub(super) fn apply_sanitized_env(cmd: &mut Command) {
    cmd.env_clear()
        .env("PATH", SANITIZED_PATH)
        .env("LC_ALL", "C")
        .env("NO_COLOR", "1");
    if let Some(home) = std::env::var_os("HOME").filter(|v| is_safe_abs_path(v)) {
        cmd.env("HOME", home);
    }
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| is_safe_abs_path(v)) {
        cmd.env("XDG_RUNTIME_DIR", dir);
    }
    if let Some(addr) =
        std::env::var_os("DBUS_SESSION_BUS_ADDRESS").filter(|v| is_safe_dbus_addr(v))
    {
        cmd.env("DBUS_SESSION_BUS_ADDRESS", addr);
    }
}

/// Spawn `cmd` with null stdio and wait up to `timeout` using adaptive polling; kills and reaps
/// the child on expiry so hung external daemons (e.g. `dconf-service`) can never stall theme sync.
pub(crate) fn run_command_status_bounded(
    cmd: &mut Command,
    timeout: Duration,
) -> BoundedCommandOutcome {
    let mut child = match cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return BoundedCommandOutcome::NotFound;
        }
        Err(_) => return BoundedCommandOutcome::IoError,
    };

    let Some(deadline) = Instant::now().checked_add(timeout.min(MAX_BOUNDED_COMMAND_TIMEOUT))
    else {
        let _ = child.kill();
        let _ = child.wait();
        return BoundedCommandOutcome::TimedOut;
    };
    let mut step_ms = 2_u64;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return BoundedCommandOutcome::Exited(status),
            Ok(None) => {
                let now = Instant::now();
                if now >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return BoundedCommandOutcome::TimedOut;
                }
                let rem = deadline.saturating_duration_since(now);
                std::thread::sleep(Duration::from_millis(step_ms).min(rem));
                step_ms = match step_ms {
                    2 => 5,
                    _ => 10,
                };
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return BoundedCommandOutcome::IoError;
            }
        }
    }
}

struct FlagResetGuard(&'static AtomicBool);

impl Drop for FlagResetGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Spawn a short-lived helper command at most once concurrently (`in_flight` guard) with strict
/// absolute path resolution, sanitized environment (`env_clear()` + validated allowlist), null
/// stdio, and a hard wall-clock timeout with kill/reap on expiry. Returns `false` if `program`
/// cannot be resolved safely, if already running (coalesced), or if spawning the worker fails.
pub(crate) fn spawn_single_flight_bounded(
    in_flight: &'static AtomicBool,
    thread_name: &'static str,
    program: String,
    args: &'static [&'static str],
    timeout: Duration,
) -> bool {
    let Some(resolved) = resolve_strict_executable(&program, std::env::var_os("PATH").as_deref())
    else {
        return false;
    };
    if in_flight
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return false;
    }
    let spawned = std::thread::Builder::new()
        .name(thread_name.to_string())
        .spawn(move || {
            let _guard = FlagResetGuard(in_flight);
            let mut cmd = Command::new(&resolved);
            cmd.args(args);
            apply_sanitized_env(&mut cmd);
            let _ = run_command_status_bounded(&mut cmd, timeout);
        });
    if spawned.is_err() {
        in_flight.store(false, Ordering::Release);
        return false;
    }
    true
}
