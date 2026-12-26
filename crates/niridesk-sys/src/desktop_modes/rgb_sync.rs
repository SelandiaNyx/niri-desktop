//! Optional out-of-process `niridesk-rgb` hardware lighting sync for desktop mode transitions.
//!
//! - **What this file owns**: `rgb_args_for_desktop_mode`, `find_rgb_binary_in`, isolated bounded
//!   subprocess runner `run_rgb_cli_bounded`, and `sync_rgb_for_desktop_mode_best_effort`.
//! - **Explicitly does NOT own**: Direct `hidraw` USB protocol encoding or mode snapshot I/O.
//! - **Safety boundaries**: Validates absolute executable path (no `..` or control bytes), scrubs
//!   env (`env_clear()` + `LC_ALL=C`, `NO_COLOR=1`, trusted `HOME`, validated absolute `XDG_*`, and
//!   intentionally NO `PATH`), isolates process group (`process_group(0)`), enforces a 2s hard
//!   timeout, rejects relative `PATH` entries and directories, and silently degrades to `Ok(())`
//!   when `niridesk-rgb` or HID hardware is absent.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::fs_safe;

/// Hard timeout for optional out-of-process `niridesk-rgb` hardware lighting sync.
pub(super) const RGB_SYNC_TIMEOUT: Duration = Duration::from_secs(2);

/// Map a desktop mode action slug to the corresponding `niridesk-rgb` CLI arguments.
///
/// `"undo"` / `"restore"` dispatches `rgb sync-theme` so hardware LEDs revert back to the active
/// desktop accent color when leaving a mode.
pub fn rgb_args_for_desktop_mode(action: &str) -> Option<&'static [&'static str]> {
    match action.trim().to_ascii_lowercase().as_str() {
        "focus" => Some(&["rgb", "mode", "focus"]),
        "gaming" => Some(&["rgb", "mode", "gaming"]),
        "presentation" => Some(&["rgb", "mode", "presentation"]),
        "eco" => Some(&["rgb", "mode", "eco"]),
        "undo" | "restore" => Some(&["rgb", "sync-theme"]),
        _ => None,
    }
}

fn is_executable_file(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_file() && (meta.permissions().mode() & 0o111 != 0))
}

/// Locate the optional `niridesk-rgb` binary safely without hardcoded usernames.
///
/// Search order:
/// 1. Sibling of the currently running binary (`exe_dir/niridesk-rgb`)
/// 2. User local bin (`$HOME/.local/bin/niridesk-rgb`)
/// 3. Absolute directories in `PATH`
pub fn find_rgb_binary_in(
    exe_dir: Option<&Path>,
    home_dir: Option<&Path>,
    path_env: Option<&OsStr>,
) -> Option<PathBuf> {
    if let Some(dir) = exe_dir {
        let candidate = dir.join("niridesk-rgb");
        if dir.is_absolute() && is_executable_file(&candidate) {
            return Some(candidate);
        }
    }

    if let Some(home) = home_dir {
        let candidate = home.join(".local/bin/niridesk-rgb");
        if home.is_absolute() && is_executable_file(&candidate) {
            return Some(candidate);
        }
    }

    if let Some(raw_path) = path_env {
        for dir in std::env::split_paths(raw_path) {
            if dir.as_os_str().is_empty() || !dir.is_absolute() {
                continue;
            }
            let candidate = dir.join("niridesk-rgb");
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }

    None
}

fn kill_rgb_process_group_and_reap(child: &mut Child) {
    let pid = child.id() as libc::pid_t;
    if pid > 0 {
        // SAFETY: Child was spawned with `.process_group(0)`, so `-pid` targets only the isolated
        // subprocess group (the child plus any descendants).
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn has_no_control_bytes(val: &OsStr) -> bool {
    let bytes = val.as_bytes();
    !bytes.is_empty()
        && !bytes.iter().any(|&b| b < 0x20 || b == 0x7f)
        && val.to_str().is_none_or(|s| !s.chars().any(char::is_control))
}

fn is_valid_abs_env_path(val: &OsStr) -> bool {
    has_no_control_bytes(val) && Path::new(val).is_absolute()
}

fn is_valid_rgb_binary_path(bin: &Path) -> bool {
    has_no_control_bytes(bin.as_os_str())
        && bin.is_absolute()
        && !bin.components().any(|c| matches!(c, Component::ParentDir))
        && is_executable_file(bin)
}

fn resolve_trusted_home_dir() -> Option<OsString> {
    if let Ok(home) = fs_safe::resolve_home_dir_trusted()
        && is_valid_abs_env_path(home.as_os_str())
    {
        return Some(home.into_os_string());
    }
    fs_safe::lookup_effective_user_passwd()
        .ok()
        .map(|info| info.home_dir)
        .filter(|p| is_valid_abs_env_path(p.as_os_str()))
        .map(PathBuf::into_os_string)
}

/// Run validated absolute sibling/resolved `bin` with a scrubbed environment (`env_clear()`,
/// `LC_ALL=C`, `NO_COLOR=1`, trusted `HOME`, validated absolute `XDG_*`, no `PATH`), isolated
/// process group, and strict bounded timeout.
///
/// Uses `Command::new(bin)` directly instead of `crate::cmd_env::sanitized_std_command` because
/// `bin` is an already-resolved absolute sibling/local path and `PATH` must remain stripped.
pub(super) fn run_rgb_cli_bounded(
    bin: &Path,
    args: &[&str],
    timeout: Duration,
) -> Result<(), String> {
    if !is_valid_rgb_binary_path(bin) {
        return Err(format!("rejected invalid rgb binary path: {}", bin.display()));
    }

    let mut cmd = Command::new(bin);
    cmd.args(args)
        .env_clear()
        .env("LC_ALL", "C")
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);

    if let Some(home) = resolve_trusted_home_dir() {
        cmd.env("HOME", home);
    }
    for key in [
        "XDG_CONFIG_HOME",
        "XDG_STATE_HOME",
        "XDG_DATA_HOME",
        "XDG_CACHE_HOME",
        "XDG_RUNTIME_DIR",
    ] {
        if let Some(val) = std::env::var_os(key).filter(|v| is_valid_abs_env_path(v)) {
            cmd.env(key, val);
        }
    }

    let mut child = cmd
        .spawn()
        .map_err(|err| format!("spawn {} failed: {err}", bin.display()))?;

    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if status.success() {
                    return Ok(());
                }
                return Err(format!("{} exited with {status}", bin.display()));
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    kill_rgb_process_group_and_reap(&mut child);
                    return Err(format!(
                        "{} timed out after {}ms",
                        bin.display(),
                        timeout.as_millis()
                    ));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(err) => {
                kill_rgb_process_group_and_reap(&mut child);
                return Err(format!("wait {} failed: {err}", bin.display()));
            }
        }
    }
}

pub(super) fn sync_rgb_for_desktop_mode_in(
    exe_dir: Option<&Path>,
    home_dir: Option<&Path>,
    path_env: Option<&OsStr>,
    action: &str,
    timeout: Duration,
) -> Result<(), String> {
    let Some(args) = rgb_args_for_desktop_mode(action) else {
        tracing::debug!(action, "ignoring unknown desktop mode action for niridesk-rgb sync");
        return Ok(());
    };
    let Some(bin) = find_rgb_binary_in(exe_dir, home_dir, path_env) else {
        tracing::debug!(action, "niridesk-rgb not found; skipping optional RGB mode sync");
        return Ok(());
    };
    if let Err(err) = run_rgb_cli_bounded(&bin, args, timeout) {
        tracing::debug!(action, %err, "optional niridesk-rgb sync skipped (non-fatal)");
    }
    Ok(())
}

/// Optional, fault-isolated best-effort hardware RGB sync for desktop mode transitions.
///
/// Silently skips and returns `Ok(())` when `niridesk-rgb` is not installed, `action` is not a
/// mapped mode, no supported HID hardware is present, or the subprocess exceeds the 2s bound.
pub fn sync_rgb_for_desktop_mode_best_effort(action: &str) -> Result<(), String> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    let home_dir = fs_safe::resolve_home_dir_trusted().ok();
    let path_env = std::env::var_os("PATH");
    sync_rgb_for_desktop_mode_in(
        exe_dir.as_deref(),
        home_dir.as_deref(),
        path_env.as_deref(),
        action,
        RGB_SYNC_TIMEOUT,
    )
}
