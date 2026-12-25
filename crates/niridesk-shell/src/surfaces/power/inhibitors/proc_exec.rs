//! Trusted system binary resolution and bounded `env_clear()` subprocess execution.
//!
//! Responsibilities:
//! - Resolves system binaries (`systemd-inhibit`, `systemctl`) to absolute executable paths via
//!   [`resolve_system_bin`] BEFORE calling `Command::new(abs_path).env_clear()`, ensuring child
//!   execution never depends on the parent process's `PATH` (including `PATH=/nonexistent`).
//! - Executes subprocesses with `env_clear()`, dedicated process group, bounded wall-clock
//!   timeout with process-group `SIGKILL` + `wait()` reaping, and capped stdout reading.
//! - Exposes [`fetch_inhibitors_bounded`] and [`trigger_uefi_firmware_reboot`] plus testable
//!   `*_from(search_dirs)` variants.
//!
//! Explicit non-responsibilities / safety boundaries:
//! - Zero GTK/GLib dependencies and zero shell invocation.
//! - Never mutates process-global environment variables and never invokes `sudo`.
//! - Rejects empty, `.`/`..`, slash-containing, NUL-containing, and non-absolute executable paths.

use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use super::parse::{PowerInhibitor, parse_inhibitors_output};

/// Hard wall-clock deadline for `systemd-inhibit` probing.
pub(crate) const INHIBITOR_TIMEOUT: Duration = Duration::from_millis(1_500);
/// Hard stdout memory cap for subprocess output (32 KiB).
pub(crate) const INHIBITOR_MAX_BYTES: usize = 32 * 1024;
/// Hard wall-clock deadline for `systemctl reboot --firmware-setup`.
pub(crate) const UEFI_REBOOT_TIMEOUT: Duration = Duration::from_millis(4_000);
/// Trusted standard system binary directories searched before `env_clear()` execution.
pub(crate) const SYSTEM_BIN_DIRS: [&str; 3] = ["/usr/bin", "/bin", "/usr/local/bin"];

/// Resolves a bare executable name strictly within `search_dirs` to an absolute/direct file path
/// that exists as a regular file (following symlinks such as Arch's `/bin -> /usr/bin`) and has
/// at least one execute permission bit (`0o111`).
///
/// Rejects empty names, `.`/`..`, and names containing `/` or `\0` to prevent escaping trusted
/// system directories. Performing this lookup BEFORE `Command::new(abs_path).env_clear()` avoids
/// `ENOENT` failures when the parent process starts with a stripped or nonexistent `PATH`.
pub(crate) fn resolve_system_bin(name: &str, search_dirs: &[&Path]) -> Option<PathBuf> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\0')
    {
        return None;
    }

    for dir in search_dirs {
        // Skip empty or relative entries so resolution never falls back to CWD or yields relative paths.
        if dir.as_os_str().is_empty() || !dir.is_absolute() {
            continue;
        }
        let candidate = dir.join(name);
        // `metadata` follows symlinks intentionally so merged-`/usr` layouts resolve cleanly.
        let Ok(meta) = std::fs::metadata(&candidate) else {
            continue;
        };
        if meta.is_file() && (meta.permissions().mode() & 0o111 != 0) {
            return Some(candidate);
        }
    }
    None
}

fn default_system_bin_dirs() -> [&'static Path; 3] {
    SYSTEM_BIN_DIRS.map(Path::new)
}

fn read_stream_bounded<R: Read>(mut reader: R, max_bytes: usize) -> Vec<u8> {
    let mut buf = Vec::with_capacity(max_bytes.min(4096));
    let mut scratch = [0u8; 4096];
    loop {
        match reader.read(&mut scratch) {
            Ok(0) => break,
            Ok(n) => {
                if buf.len() < max_bytes {
                    let take = (max_bytes - buf.len()).min(n);
                    buf.extend_from_slice(&scratch[..take]);
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    buf
}

fn kill_process_group_and_reap(child: &mut Child) {
    if let Ok(pid) = i32::try_from(child.id())
        && pid > 1
    {
        // SAFETY: Child was spawned in its own process group via `process_group(0)` and `pid > 1`.
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    } else {
        let _ = child.kill();
    }
    let _ = child.wait();
}

/// Runs a subprocess at a resolved absolute executable path with `env_clear()`, its own process
/// group, bounded wall-clock timeout, process-group `SIGKILL` + `wait()` on timeout, and a hard
/// stdout memory cap.
pub(crate) fn run_bounded_command(
    exe: &Path,
    args: &[&str],
    timeout: Duration,
    max_output_bytes: usize,
) -> Result<(bool, Vec<u8>), String> {
    use std::os::unix::process::CommandExt;

    // On Linux, `execvp` consults the *parent* process `PATH` even after `cmd.env_clear()`.
    // Require an absolute path so callers always resolve via `resolve_system_bin` first.
    if !exe.is_absolute() {
        return Err(format!(
            "refusing to execute non-absolute path under env_clear(): {}",
            exe.display()
        ));
    }

    let mut cmd = Command::new(exe);
    cmd.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LC_ALL", "C.UTF-8")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0);

    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let stdout_handle = match child.stdout.take() {
        Some(s) => match std::thread::Builder::new()
            .name("niridesk-proc-out".to_string())
            .spawn(move || read_stream_bounded(s, max_output_bytes))
        {
            Ok(h) => Some(h),
            Err(err) => {
                kill_process_group_and_reap(&mut child);
                return Err(err.to_string());
            }
        },
        None => None,
    };

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Ok(st),
            Ok(None) => {
                if Instant::now() >= deadline {
                    kill_process_group_and_reap(&mut child);
                    break Err("command timed out".to_string());
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(err) => {
                kill_process_group_and_reap(&mut child);
                break Err(err.to_string());
            }
        }
    };

    let stdout = stdout_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let st = status?;
    Ok((st.success(), stdout))
}

/// Probes active `systemd-inhibit` blockers using an executable resolved from `search_dirs`.
/// Returns an empty list gracefully when `systemd-inhibit` is absent, non-executable, or fails.
pub(crate) fn fetch_inhibitors_bounded_from(search_dirs: &[&Path]) -> Vec<PowerInhibitor> {
    let Some(exe) = resolve_system_bin("systemd-inhibit", search_dirs) else {
        tracing::debug!("systemd-inhibit not found in standard system directories");
        return Vec::new();
    };
    let deadline = Instant::now() + INHIBITOR_TIMEOUT;

    // Prefer untruncated JSON output (systemd >= 255), falling back to plain columns on older builds.
    if let Ok((true, bytes)) = run_bounded_command(
        &exe,
        &["--list", "--no-legend", "--no-pager", "--json=short"],
        INHIBITOR_TIMEOUT,
        INHIBITOR_MAX_BYTES,
    ) {
        return parse_inhibitors_output(&String::from_utf8_lossy(&bytes));
    }

    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining < Duration::from_millis(50) {
        return Vec::new();
    }

    if let Ok((true, bytes)) = run_bounded_command(
        &exe,
        &["--list", "--no-legend", "--no-pager"],
        remaining,
        INHIBITOR_MAX_BYTES,
    ) {
        return parse_inhibitors_output(&String::from_utf8_lossy(&bytes));
    }

    Vec::new()
}

/// Probes active `systemd-inhibit` blockers from [`SYSTEM_BIN_DIRS`].
pub(crate) fn fetch_inhibitors_bounded() -> Vec<PowerInhibitor> {
    fetch_inhibitors_bounded_from(&default_system_bin_dirs())
}

/// Triggers `systemctl reboot --firmware-setup` using an executable resolved from `search_dirs`.
pub(crate) fn trigger_uefi_firmware_reboot_from(search_dirs: &[&Path]) -> Result<(), String> {
    let exe = resolve_system_bin("systemctl", search_dirs)
        .ok_or_else(|| "systemctl executable not found in standard system directories".to_string())?;
    let (ok, _) = run_bounded_command(
        &exe,
        &["reboot", "--firmware-setup"],
        UEFI_REBOOT_TIMEOUT,
        INHIBITOR_MAX_BYTES,
    )?;
    if ok {
        Ok(())
    } else {
        Err("systemctl reboot --firmware-setup exited non-zero".to_string())
    }
}

/// Triggers `systemctl reboot --firmware-setup` resolved from [`SYSTEM_BIN_DIRS`].
pub(crate) fn trigger_uefi_firmware_reboot() -> Result<(), String> {
    trigger_uefi_firmware_reboot_from(&default_system_bin_dirs())
}
