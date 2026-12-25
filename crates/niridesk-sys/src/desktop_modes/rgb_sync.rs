//! Optional out-of-process `niridesk-rgb` hardware lighting sync for desktop mode transitions.
//!
//! - **What this file owns**: `rgb_args_for_desktop_mode`, `find_rgb_binary_in`, isolated bounded
//!   subprocess runner `run_rgb_cli_bounded`, and `sync_rgb_for_desktop_mode_best_effort`.
//! - **Explicitly does NOT own**: Direct `hidraw` USB protocol encoding or mode snapshot I/O.
//! - **Safety boundaries**: Scrubs env (`env_clear()`), isolates process group (`process_group(0)`),
//!   enforces a 2s hard timeout, rejects relative `PATH` entries and directories, and silently
//!   degrades to `Ok(())` when `niridesk-rgb` or HID hardware is absent.

use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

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

/// Run `bin` with a scrubbed environment (`env_clear()` + minimal `HOME`/`XDG_*`), isolated process
/// group, and strict bounded timeout.
pub(super) fn run_rgb_cli_bounded(
    bin: &Path,
    args: &[&str],
    timeout: Duration,
) -> Result<(), String> {
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);

    for key in [
        "HOME",
        "XDG_CONFIG_HOME",
        "XDG_STATE_HOME",
        "XDG_DATA_HOME",
        "XDG_CACHE_HOME",
        "XDG_RUNTIME_DIR",
    ] {
        if let Some(val) = std::env::var_os(key) {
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
    let home_dir = std::env::var_os("HOME").map(PathBuf::from);
    let path_env = std::env::var_os("PATH");
    sync_rgb_for_desktop_mode_in(
        exe_dir.as_deref(),
        home_dir.as_deref(),
        path_env.as_deref(),
        action,
        RGB_SYNC_TIMEOUT,
    )
}
