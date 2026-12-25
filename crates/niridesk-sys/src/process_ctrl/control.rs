//! Guarded process priority (`nice` / `pkexec renice`) and `SIGSTOP`/`SIGCONT` control.
//!
//! Responsibilities:
//! - Enforce protected-PID (`pid <= 1`, self-PID) and active-`geteuid()` ownership guards.
//! - Adjust scheduling priority via unprivileged `libc::setpriority` fast-path (including sibling
//!   threads under `/proc/<pid>/task`) with a Polkit `pkexec renice` fallback (direct argv, no
//!   shell, 30s timeout) when elevation is required.
//! - Send `SIGSTOP`/`SIGCONT` strictly to verified user-owned non-protected processes.
//!
//! Boundaries & safety:
//! - Intentionally reads `/proc/<pid>/status` and `/proc/<pid>/stat` without `O_NOFOLLOW` because
//!   procfs entries are kernel-managed virtual files rather than user-writable paths.
//! - Every `unsafe` call (`geteuid`, `setpriority`, `kill`) carries an explicit `// SAFETY:` proof.

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use crate::system_ops::{SystemOpsError, ensure_command_available};

use super::proc_inspect::{parse_proc_stat_nice, parse_proc_status_fields};

const PKEXEC_RENICE_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_PROC_META_BYTES: usize = 64 * 1024;

/// Verify that `pid` is safe to control (`pid > 1`, `pid != self`, and owned by the active `geteuid()`).
pub fn verify_user_controllable_pid(pid: i32) -> Result<(), SystemOpsError> {
    if pid <= 1 || pid == std::process::id() as i32 {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing to control protected PID {pid}"
        )));
    }

    let status_path = PathBuf::from(format!("/proc/{pid}/status"));
    let status_txt =
        match crate::fs_safe::read_string_bounded_strict(&status_path, MAX_PROC_META_BYTES, false) {
        Ok(txt) => txt,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(SystemOpsError::Validation(format!(
                "process {pid} no longer exists"
            )));
        }
        Err(err) => return Err(SystemOpsError::Io(err)),
    };

    let fields = parse_proc_status_fields(&status_txt);
    if !fields.has_uid {
        return Err(SystemOpsError::PermissionDenied(format!(
            "unable to verify owner UID for PID {pid}"
        )));
    }

    // SAFETY: `geteuid()` is thread-safe and infallible.
    let my_euid = unsafe { libc::geteuid() };
    if fields.uid != my_euid || fields.euid != my_euid {
        return Err(SystemOpsError::PermissionDenied(format!(
            "PID {pid} belongs to UID {} (euid {}), not active user UID {my_euid}",
            fields.uid, fields.euid
        )));
    }

    Ok(())
}

/// Build validated argv passed to `pkexec` (`renice -n <nice> -p <pid>`, direct argv, no shell).
pub fn build_pkexec_renice_args(pid: i32, nice: i32) -> Result<Vec<String>, SystemOpsError> {
    if pid <= 1 {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing to renice protected PID {pid}"
        )));
    }
    if !(-20..=19).contains(&nice) {
        return Err(SystemOpsError::Validation(format!(
            "nice value {nice} out of range (expected -20..=19)"
        )));
    }
    Ok(vec![
        "renice".to_string(),
        "-n".to_string(),
        nice.to_string(),
        "-p".to_string(),
        pid.to_string(),
    ])
}

fn try_unprivileged_setpriority_threads(pid: i32, nice: i32) {
    let Ok(entries) = fs::read_dir(format!("/proc/{pid}/task")) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(tid) = entry.file_name().to_string_lossy().parse::<i32>() else {
            continue;
        };
        if tid <= 1 || tid == pid {
            continue;
        }
        // SAFETY: `tid > 1`, `PRIO_PROCESS` targets a valid Linux thread ID.
        let _ = unsafe { libc::setpriority(libc::PRIO_PROCESS, tid as libc::id_t, nice) };
    }
}

/// Set Linux scheduling `nice` value (`-20..=19`) for `pid`.
///
/// Uses unprivileged `libc::setpriority` directly when `nice >= 0`, owned by the active user,
/// and `nice >= current_nice`. Falls back cleanly to `pkexec renice -n <nice> -p <pid>`
/// (direct argv, no shell, 30s timeout) whenever privilege is required.
pub async fn set_process_nice(pid: i32, nice: i32) -> Result<(), SystemOpsError> {
    if pid <= 1 {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing to renice protected PID {pid}"
        )));
    }
    if !(-20..=19).contains(&nice) {
        return Err(SystemOpsError::Validation(format!(
            "nice value {nice} out of range (expected -20..=19)"
        )));
    }

    let proc_dir = PathBuf::from(format!("/proc/{pid}"));
    let status_txt = match crate::fs_safe::read_string_bounded_strict(
        &proc_dir.join("status"),
        MAX_PROC_META_BYTES,
        false,
    ) {
        Ok(txt) => txt,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(SystemOpsError::Validation(format!(
                "process {pid} no longer exists"
            )));
        }
        Err(err) => return Err(SystemOpsError::Io(err)),
    };
    let status = parse_proc_status_fields(&status_txt);
    // SAFETY: `geteuid()` is thread-safe and infallible.
    let my_euid = unsafe { libc::geteuid() };
    let owned_by_me = status.has_uid && status.uid == my_euid && status.euid == my_euid;

    let current_nice = crate::fs_safe::read_string_bounded_strict(
        &proc_dir.join("stat"),
        MAX_PROC_META_BYTES,
        false,
    )
    .ok()
    .and_then(|s| parse_proc_stat_nice(&s));

    if nice >= 0 && owned_by_me && current_nice.is_some_and(|cur| nice >= cur) {
        // SAFETY: `pid > 1` and owned by current user; `setpriority` only writes kernel priority.
        let rc = unsafe { libc::setpriority(libc::PRIO_PROCESS, pid as libc::id_t, nice) };
        if rc == 0 {
            try_unprivileged_setpriority_threads(pid, nice);
            return Ok(());
        }
        let err = std::io::Error::last_os_error();
        match err.raw_os_error() {
            Some(libc::ESRCH) => {
                return Err(SystemOpsError::Validation(format!(
                    "process {pid} no longer exists"
                )));
            }
            Some(libc::EACCES | libc::EPERM) => {}
            _ => return Err(SystemOpsError::Io(err)),
        }
    }

    let args = build_pkexec_renice_args(pid, nice)?;
    if !ensure_command_available("pkexec") || !ensure_command_available("renice") {
        return Err(SystemOpsError::CommandFailed(
            "pkexec or renice is unavailable in PATH for privileged priority adjustment".into(),
        ));
    }

    let label = format!("pkexec renice -n {nice} -p {pid}");
    crate::polkit::run_pkexec_strict_async(&args, PKEXEC_RENICE_TIMEOUT, &label)
        .await
        .map(|_| ())
        .map_err(|err| match err {
            crate::polkit::PkexecError::NotFound => SystemOpsError::CommandFailed(
                "pkexec is unavailable in PATH for privileged priority adjustment".into(),
            ),
            crate::polkit::PkexecError::Dismissed => SystemOpsError::PermissionDenied(
                "Polkit authentication cancelled or dismissed".into(),
            ),
            crate::polkit::PkexecError::AuthOrExecFailed(msg) => {
                SystemOpsError::PermissionDenied(msg)
            }
            other => SystemOpsError::CommandFailed(other.to_string()),
        })
}

/// Safely suspend (`SIGSTOP`) or resume (`SIGCONT`) a user-owned non-protected process.
pub fn suspend_or_resume_process(pid: i32, suspend: bool) -> Result<(), SystemOpsError> {
    verify_user_controllable_pid(pid)?;
    let sig = if suspend {
        libc::SIGSTOP
    } else {
        libc::SIGCONT
    };
    // SAFETY: Verified `pid > 1`, `pid != self`, and owned by active `geteuid()`.
    let rc = unsafe { libc::kill(pid, sig) };
    if rc < 0 {
        let err = std::io::Error::last_os_error();
        return match err.raw_os_error() {
            Some(libc::ESRCH) => Err(SystemOpsError::Validation(format!(
                "process {pid} no longer exists"
            ))),
            Some(libc::EPERM) => Err(SystemOpsError::PermissionDenied(format!(
                "permission denied signaling PID {pid}"
            ))),
            _ => Err(SystemOpsError::Io(err)),
        };
    }
    Ok(())
}
