//! System power actions (`systemctl reboot` / `systemctl poweroff`) triggered from the greeter.

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use niridesk_sys::polkit::SANITIZED_PKEXEC_PATH;
use thiserror::Error;

/// Upper bound on waiting for `systemctl reboot` / `systemctl poweroff` before forcing kill+reap
/// so a stuck inhibitor never leaks a reaper thread or freezes the UI thread on `EAGAIN`.
const POWER_ACTION_WAIT_TIMEOUT: Duration = Duration::from_secs(15);

/// System power transitions exposed by the greeter action dock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PowerAction {
    Reboot,
    PowerOff,
}

impl PowerAction {
    /// Return the direct executable and argument slice (never invoked through a shell).
    pub const fn command_argv(self) -> (&'static str, &'static [&'static str]) {
        match self {
            Self::Reboot => ("systemctl", &["reboot"]),
            Self::PowerOff => ("systemctl", &["poweroff"]),
        }
    }
}

#[derive(Debug, Error)]
pub enum PowerError {
    #[error("failed to spawn '{program}': {source}")]
    Spawn {
        program: &'static str,
        #[source]
        source: io::Error,
    },
}

/// Resolve a bare executable strictly within absolute, traversal-free, control-free segments of
/// `path_var`.
///
/// Rejects empty names, `.`, leading `-`, `..`, `/`, `\`, `\0`, and control chars, and skips
/// empty, relative, traversal, or control-char `PATH` entries so lookups never consult CWD or an
/// untrusted inherited `PATH`.
fn resolve_system_bin_in_path(program: &str, path_var: &OsStr) -> Option<PathBuf> {
    if program.is_empty()
        || program == "."
        || program.starts_with('-')
        || program.contains("..")
        || program.contains('/')
        || program.contains('\\')
        || program.contains('\0')
        || program.chars().any(char::is_control)
    {
        return None;
    }
    env::split_paths(path_var).find_map(|dir| {
        let bytes = dir.as_os_str().as_bytes();
        if bytes.is_empty()
            || bytes.iter().any(|&b| b < 0x20 || b == 0x7f)
            || dir.to_str().is_some_and(|s| s.chars().any(char::is_control))
            || !dir.is_absolute()
            || bytes.split(|&b| b == b'/').any(|seg| seg == b"." || seg == b"..")
        {
            return None;
        }
        let candidate = dir.join(program);
        fs::metadata(&candidate)
            .is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
            .then_some(candidate)
    })
}

/// Spawn `systemctl reboot` or `systemctl poweroff` cleanly without a shell, with a cleared
/// environment, sanitized system `PATH`, and absolute binary resolution, reaping the child process
/// with a bounded wait in a detached thread (or synchronously if spawning the reaper fails).
pub fn execute_power_action(action: PowerAction) -> Result<(), PowerError> {
    let (program, args) = action.command_argv();
    let bin_path = resolve_system_bin_in_path(program, OsStr::new(SANITIZED_PKEXEC_PATH))
        .ok_or_else(|| PowerError::Spawn {
            program,
            source: io::Error::new(
                io::ErrorKind::NotFound,
                format!("{program} not found in sanitized system PATH"),
            ),
        })?;
    let child = Command::new(&bin_path)
        .args(args)
        .env_clear()
        .env("PATH", SANITIZED_PKEXEC_PATH)
        .env("LC_ALL", "C")
        .env("NO_COLOR", "1")
        .env("SYSTEMD_COLORS", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|source| PowerError::Spawn { program, source })?;
    reap_spawned_child(child);
    Ok(())
}

/// Kill `child` (and its isolated process group when `pid` is the group leader) and reap it.
fn kill_child_and_reap(child: &mut Child) {
    if let Ok(pid) = libc::pid_t::try_from(child.id())
        && pid > 0
    {
        // SAFETY: `getpgid` and `kill` are POSIX calls on our own un-reaped child PID. We signal
        // `-pid` only when `pid` is its own process group leader (set via `.process_group(0)` in
        // `execute_power_action`), ensuring we never signal an unrelated process group.
        unsafe {
            if libc::getpgid(pid) == pid {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Wait for `child` up to `timeout`, killing and reaping it if it hangs or `try_wait` errors.
fn wait_child_bounded(child: &mut Child, timeout: Duration) {
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) => {
                let elapsed = Instant::now().saturating_duration_since(started);
                if elapsed >= timeout {
                    tracing::warn!(
                        pid = child.id(),
                        timeout_ms = timeout.as_millis() as u64,
                        "power action child timed out; sending SIGKILL and reaping"
                    );
                    kill_child_and_reap(child);
                    return;
                }
                let step = if elapsed < Duration::from_millis(50) {
                    Duration::from_millis(5)
                } else if elapsed < Duration::from_millis(250) {
                    Duration::from_millis(20)
                } else {
                    Duration::from_millis(50)
                };
                thread::sleep(step);
            }
            Err(err) => {
                tracing::warn!(pid = child.id(), error = %err, "power action try_wait failed; reaping");
                kill_child_and_reap(child);
                return;
            }
        }
    }
}

/// Reap `child` on a tiny detached thread so the Wayland UI loop is never stalled waiting on
/// systemd inhibitors, falling back to a bounded wait on the exact same `Child` if thread
/// creation fails (guaranteed zero zombie leak even under `EAGAIN`).
fn reap_spawned_child(child: Child) {
    let slot = Arc::new(Mutex::new(Some(child)));
    let worker_slot = Arc::clone(&slot);
    if let Err(err) = thread::Builder::new()
        .name("niridesk-power-reap".to_string())
        .spawn(move || {
            let taken = worker_slot.lock().ok().and_then(|mut g| g.take());
            if let Some(mut c) = taken {
                wait_child_bounded(&mut c, POWER_ACTION_WAIT_TIMEOUT);
            }
        })
    {
        tracing::warn!(error = %err, "failed to spawn power reaper thread; waiting synchronously");
        let taken = slot.lock().ok().and_then(|mut g| g.take());
        if let Some(mut c) = taken {
            wait_child_bounded(&mut c, POWER_ACTION_WAIT_TIMEOUT);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::Read;
    use std::path::Path;

    use super::*;

    const MAX_PROC_STAT_BYTES: usize = 64 * 1024;

    /// Read a procfs/text file up to `max_bytes` without `O_NOFOLLOW` or pre-read `metadata().len()`
    /// checks (Linux procfs reports `st_size = 0`).
    fn read_string_bounded(path: &Path, max_bytes: usize) -> io::Result<String> {
        let file = File::open(path)?;
        let limit = (max_bytes as u64).saturating_add(1);
        let mut buf = Vec::new();
        file.take(limit).read_to_end(&mut buf)?;
        if buf.len() > max_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "file exceeds bounded read limit",
            ));
        }
        String::from_utf8(buf).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
    }

    #[test]
    fn power_action_command_vectors_match_systemctl_contract() {
        assert_eq!(PowerAction::Reboot.command_argv(), ("systemctl", &["reboot"][..]));
        assert_eq!(
            PowerAction::PowerOff.command_argv(),
            ("systemctl", &["poweroff"][..])
        );
    }

    #[test]
    fn resolve_system_bin_rejects_traversal_and_relative_path_entries() {
        let bad_path = OsStr::new(".:relative:/nonexistent_niridesk_dir");
        assert!(resolve_system_bin_in_path("true", bad_path).is_none());
        let safe_path = OsStr::new(SANITIZED_PKEXEC_PATH);
        assert!(resolve_system_bin_in_path("", safe_path).is_none());
        assert!(resolve_system_bin_in_path(".", safe_path).is_none());
        assert!(resolve_system_bin_in_path("..", safe_path).is_none());
        assert!(resolve_system_bin_in_path("/usr/bin/true", safe_path).is_none());
        assert!(resolve_system_bin_in_path("-true", safe_path).is_none());
        assert!(resolve_system_bin_in_path("true\n", safe_path).is_none());
        assert!(resolve_system_bin_in_path("true\0", safe_path).is_none());
        assert!(resolve_system_bin_in_path("true", OsStr::new("/usr/../usr/bin")).is_none());
        assert!(resolve_system_bin_in_path("true", OsStr::new("/usr/./bin")).is_none());
        assert!(resolve_system_bin_in_path("true", OsStr::new("/usr/bin/.")).is_none());
        assert!(resolve_system_bin_in_path("true", safe_path).is_some_and(|p| p.is_absolute()));
    }

    #[test]
    fn reap_spawned_child_reaps_process_without_leaving_zombie() {
        let child = Command::new("true")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn /usr/bin/true");
        let pid = child.id();
        reap_spawned_child(child);

        // Give the tiny reaper thread a brief window to call `waitpid`.
        let mut reaped = false;
        for _ in 0..50 {
            let proc_stat = format!("/proc/{pid}/stat");
            match read_string_bounded(Path::new(&proc_stat), MAX_PROC_STAT_BYTES) {
                Err(_) => {
                    reaped = true;
                    break;
                }
                Ok(text) => {
                    // Zombie state is `'Z'` immediately after `(comm) `.
                    if let Some((_, rest)) = text.rsplit_once(") ")
                        && !rest.starts_with('Z')
                    {
                        thread::sleep(std::time::Duration::from_millis(10));
                        continue;
                    }
                    thread::sleep(std::time::Duration::from_millis(10));
                }
            }
        }
        assert!(reaped, "child pid {pid} should be reaped cleanly");
    }
}
