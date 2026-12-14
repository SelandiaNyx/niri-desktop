//! Safe Linux `/proc` process deep inspection, priority (`nice` / `pkexec renice`),
//! and `SIGSTOP`/`SIGCONT` suspend/resume governance for Selandia Studio.
//!
//! Designed for universal `x86_64` Arch Linux derivatives: zero shell interpolation,
//! strict UID & protected-PID guards (`pid <= 1`, self-PID never suspended/killed),
//! unprivileged `setpriority` fast-path when allowed by Linux, and Polkit `pkexec renice`
//! fallback with a 30s timeout when elevating priority.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::system_ops::{SystemOpsError, ensure_command_available};

const PKEXEC_RENICE_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_CMDLINE_BYTES: usize = 4096;

/// Deep `/proc/<pid>` snapshot returned by [`inspect_process_detail`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessDetailInfo {
    pub pid: i32,
    pub ppid: i32,
    pub uid: u32,
    pub threads: u32,
    pub nice: i32,
    pub state: String,
    pub cpus_allowed_list: String,
    pub cgroup_path: String,
    pub exe_path: Option<String>,
    pub cmdline: String,
    pub vm_rss_kib: u64,
}

/// Parsed fields extracted from `/proc/<pid>/status`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProcStatusFields {
    pub ppid: i32,
    pub uid: u32,
    pub euid: u32,
    pub has_uid: bool,
    pub threads: u32,
    pub state: String,
    pub cpus_allowed_list: String,
    pub vm_rss_kib: u64,
}

/// Parse key process fields (`PPid`, `Uid`, `Threads`, `State`, `Cpus_allowed_list`, `VmRSS`)
/// from `/proc/<pid>/status` content with graceful defaults for missing entries.
pub fn parse_proc_status_fields(status_txt: &str) -> ProcStatusFields {
    let mut out = ProcStatusFields::default();
    for line in status_txt.lines() {
        if let Some(rest) = line.strip_prefix("PPid:") {
            if let Ok(ppid) = rest.trim().parse::<i32>() {
                out.ppid = ppid;
            }
        } else if let Some(rest) = line.strip_prefix("Uid:") {
            let mut parts = rest.split_whitespace();
            if let Some(ruid) = parts.next().and_then(|s| s.parse::<u32>().ok()) {
                let euid = parts
                    .next()
                    .and_then(|s| s.parse::<u32>().ok())
                    .unwrap_or(ruid);
                out.uid = ruid;
                out.euid = euid;
                out.has_uid = true;
            }
        } else if let Some(rest) = line.strip_prefix("Threads:") {
            if let Ok(threads) = rest.trim().parse::<u32>() {
                out.threads = threads;
            }
        } else if let Some(rest) = line.strip_prefix("State:") {
            let state = rest.trim();
            if !state.is_empty() {
                out.state = state.to_string();
            }
        } else if let Some(rest) = line.strip_prefix("Cpus_allowed_list:") {
            let list = rest.trim();
            if !list.is_empty() {
                out.cpus_allowed_list = list.to_string();
            }
        } else if let Some(rest) = line.strip_prefix("VmRSS:")
            && let Some(kib) = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<u64>().ok())
        {
            out.vm_rss_kib = kib;
        }
    }
    out
}

/// Parse the kernel `nice` value (field 19 of `/proc/<pid>/stat`), safely handling
/// `comm` names that contain whitespace and parentheses such as `(Web Content)`.
pub fn parse_proc_stat_nice(stat_txt: &str) -> Option<i32> {
    let open = stat_txt.find('(')?;
    let (before_close, after_paren) = stat_txt.rsplit_once(") ")?;
    if before_close.len() <= open {
        return None;
    }
    // After `) `, field 0 is `state` (proc(5) #3), so index 16 is `nice` (proc(5) #19).
    after_paren.split_whitespace().nth(16)?.parse::<i32>().ok()
}

/// Extract the primary cgroup v2 path (`0::<path>`) or first cgroup hierarchy path from
/// `/proc/<pid>/cgroup`.
pub fn parse_proc_cgroup_path(cgroup_txt: &str) -> String {
    let mut fallback: Option<String> = None;
    for raw in cgroup_txt.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(v2) = line.strip_prefix("0::") {
            return v2.trim().to_string();
        }
        if fallback.is_none() {
            let mut parts = line.splitn(3, ':');
            if let (Some(_id), Some(_ctrl), Some(path)) =
                (parts.next(), parts.next(), parts.next())
            {
                let p = path.trim();
                if !p.is_empty() {
                    fallback = Some(p.to_string());
                }
            }
        }
    }
    fallback.unwrap_or_default()
}

fn read_proc_cmdline(cmdline_path: &Path) -> String {
    let Ok(file) = fs::File::open(cmdline_path) else {
        return String::new();
    };
    let mut buf = Vec::with_capacity(512);
    if file
        .take(MAX_CMDLINE_BYTES as u64)
        .read_to_end(&mut buf)
        .is_err()
        || buf.is_empty()
    {
        return String::new();
    }
    buf.split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Inspect detailed `/proc/<pid>` metadata (`status`, `stat`, `cgroup`, `cmdline`, `exe`).
pub fn inspect_process_detail(pid: i32) -> Result<ProcessDetailInfo, SystemOpsError> {
    if pid <= 0 {
        return Err(SystemOpsError::Validation(format!("invalid PID {pid}")));
    }

    let proc_dir = PathBuf::from(format!("/proc/{pid}"));
    let status_txt = match fs::read_to_string(proc_dir.join("status")) {
        Ok(txt) => txt,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(SystemOpsError::Validation(format!(
                "process {pid} no longer exists"
            )));
        }
        Err(err) => return Err(SystemOpsError::Io(err)),
    };

    let mut status = parse_proc_status_fields(&status_txt);
    if status.state.is_empty() {
        status.state = "unknown".to_string();
    }

    let nice = fs::read_to_string(proc_dir.join("stat"))
        .ok()
        .and_then(|s| parse_proc_stat_nice(&s))
        .unwrap_or(0);

    let cgroup_path = fs::read_to_string(proc_dir.join("cgroup"))
        .map(|s| parse_proc_cgroup_path(&s))
        .unwrap_or_default();

    let exe_path = fs::read_link(proc_dir.join("exe"))
        .ok()
        .map(|p| p.to_string_lossy().into_owned());

    let cmdline = read_proc_cmdline(&proc_dir.join("cmdline"));

    Ok(ProcessDetailInfo {
        pid,
        ppid: status.ppid,
        uid: status.uid,
        threads: status.threads,
        nice,
        state: status.state,
        cpus_allowed_list: status.cpus_allowed_list,
        cgroup_path,
        exe_path,
        cmdline,
        vm_rss_kib: status.vm_rss_kib,
    })
}

/// Verify that `pid` is safe to control (`pid > 1`, `pid != self`, and owned by the active `geteuid()`).
pub fn verify_user_controllable_pid(pid: i32) -> Result<(), SystemOpsError> {
    if pid <= 1 || pid == std::process::id() as i32 {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing to control protected PID {pid}"
        )));
    }

    let status_path = PathBuf::from(format!("/proc/{pid}/status"));
    let status_txt = match fs::read_to_string(&status_path) {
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
    let status_txt = match fs::read_to_string(proc_dir.join("status")) {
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

    let current_nice = fs::read_to_string(proc_dir.join("stat"))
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

    let mut cmd = Command::new("pkexec");
    cmd.args(&args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .kill_on_drop(true);

    let out = tokio::time::timeout(PKEXEC_RENICE_TIMEOUT, cmd.output())
        .await
        .map_err(|_| {
            SystemOpsError::CommandFailed(format!(
                "timed out running pkexec renice -n {nice} -p {pid}"
            ))
        })??;

    if !out.status.success() {
        let code = out.status.code().unwrap_or(-1);
        if matches!(code, 126 | 127) {
            return Err(SystemOpsError::PermissionDenied(
                "Polkit authentication cancelled or dismissed".into(),
            ));
        }
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let detail = if !stderr.is_empty() {
            stderr
        } else if !stdout.is_empty() {
            stdout
        } else {
            format!("pkexec renice exited with status {code}")
        };
        return Err(SystemOpsError::CommandFailed(detail));
    }

    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_proc_status_fields_cleanly() {
        let sample = "\
Name:\tfirefox
Umask:\t0022
State:\tS (sleeping)
Tgid:\t4242
Pid:\t4242
PPid:\t1337
Uid:\t1000\t1000\t1000\t1000
VmRSS:\t  512040 kB
Threads:\t37
Cpus_allowed_list:\t0-7,12-15
";
        let fields = parse_proc_status_fields(sample);
        assert_eq!(fields.ppid, 1337);
        assert_eq!(fields.uid, 1000);
        assert_eq!(fields.euid, 1000);
        assert!(fields.has_uid);
        assert_eq!(fields.threads, 37);
        assert_eq!(fields.state, "S (sleeping)");
        assert_eq!(fields.cpus_allowed_list, "0-7,12-15");
        assert_eq!(fields.vm_rss_kib, 512_040);

        let empty = parse_proc_status_fields("");
        assert_eq!(empty.ppid, 0);
        assert!(!empty.has_uid);
        assert_eq!(empty.threads, 0);
        assert!(empty.state.is_empty());
    }

    #[test]
    fn parses_proc_stat_nice_including_spaces_and_parens_in_comm() {
        // Synthetic /proc/<pid>/stat with comm = "(Web Content (GPU) 1)" and nice = -5 (index 16 after ") ")
        let stat_line = "9876 (Web Content (GPU) 1) S 1000 9876 9876 0 -1 4194304 100 0 0 0 120 45 0 0 15 -5 12 0 123456 99999 42 18446744073709551615 0 0 0 0 0 0 0 0 0 0 0 0 17 3 0 0 0 0 0\n";
        assert_eq!(parse_proc_stat_nice(stat_line), Some(-5));

        let stat_positive = "1024 (Web Content) R 1 1024 1024 0 -1 4194304 10 0 0 0 1 2 0 0 39 19 1 0 99 0 0 0\n";
        assert_eq!(parse_proc_stat_nice(stat_positive), Some(19));

        assert_eq!(parse_proc_stat_nice("malformed stat"), None);
    }

    #[test]
    fn parses_cgroup_v2_and_hybrid_fallback() {
        assert_eq!(
            parse_proc_cgroup_path(
                "12:pids:/user.slice\n0::/user.slice/user-1000.slice/session-1.scope\n"
            ),
            "/user.slice/user-1000.slice/session-1.scope"
        );
        assert_eq!(
            parse_proc_cgroup_path("1:name=systemd:/init.scope\n"),
            "/init.scope"
        );
        assert_eq!(parse_proc_cgroup_path(""), "");
    }

    #[test]
    fn inspects_current_process_detail_live() {
        let self_pid = std::process::id() as i32;
        let info = inspect_process_detail(self_pid).expect("self process should be inspectable");
        assert_eq!(info.pid, self_pid);
        assert!(info.ppid > 0);
        assert!(info.threads >= 1);
        assert!(!info.state.is_empty());
        assert!(!info.cpus_allowed_list.is_empty());
        assert!(info.exe_path.is_some());
        assert!(inspect_process_detail(0).is_err());
        assert!(inspect_process_detail(-1).is_err());
    }

    #[test]
    fn verify_user_controllable_pid_rejects_protected_and_self_pids() {
        for bad in [-10, 0, 1, std::process::id() as i32] {
            let err = verify_user_controllable_pid(bad).expect_err("must reject protected PID");
            assert!(matches!(err, SystemOpsError::PermissionDenied(_)));
        }
        assert!(matches!(
            suspend_or_resume_process(1, true),
            Err(SystemOpsError::PermissionDenied(_))
        ));
        assert!(matches!(
            suspend_or_resume_process(std::process::id() as i32, true),
            Err(SystemOpsError::PermissionDenied(_))
        ));
    }

    #[test]
    fn build_pkexec_renice_args_validates_pid_and_range() {
        assert_eq!(
            build_pkexec_renice_args(4321, -5).expect("valid args"),
            vec!["renice", "-n", "-5", "-p", "4321"]
        );
        assert_eq!(
            build_pkexec_renice_args(4321, 19).expect("valid max nice"),
            vec!["renice", "-n", "19", "-p", "4321"]
        );
        assert!(matches!(
            build_pkexec_renice_args(1, 0),
            Err(SystemOpsError::PermissionDenied(_))
        ));
        assert!(matches!(
            build_pkexec_renice_args(0, 10),
            Err(SystemOpsError::PermissionDenied(_))
        ));
        assert!(matches!(
            build_pkexec_renice_args(4321, -21),
            Err(SystemOpsError::Validation(_))
        ));
        assert!(matches!(
            build_pkexec_renice_args(4321, 20),
            Err(SystemOpsError::Validation(_))
        ));
    }

    #[tokio::test]
    async fn controls_ephemeral_child_process_safely() {
        struct ChildGuard(std::process::Child);
        impl Drop for ChildGuard {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }

        let child = match std::process::Command::new("sleep")
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(c) => ChildGuard(c),
            Err(_) => return,
        };
        let pid = child.0.id() as i32;

        verify_user_controllable_pid(pid).expect("child owned by current user must be controllable");
        let detail = inspect_process_detail(pid).expect("child should be inspectable");
        assert_eq!(detail.pid, pid);

        suspend_or_resume_process(pid, true).expect("SIGSTOP should succeed on owned child");
        suspend_or_resume_process(pid, false).expect("SIGCONT should succeed on owned child");

        // Raise or keep nice >= current_nice (works unprivileged even under `nice -n 19` test runners).
        let target_nice = detail.nice.max(19);
        set_process_nice(pid, target_nice)
            .await
            .expect("unprivileged setpriority >= current_nice should succeed");
        let updated = inspect_process_detail(pid).expect("child detail after renice");
        assert_eq!(updated.nice, target_nice);

        assert!(matches!(
            set_process_nice(1, 0).await,
            Err(SystemOpsError::PermissionDenied(_))
        ));
        assert!(matches!(
            set_process_nice(pid, 25).await,
            Err(SystemOpsError::Validation(_))
        ));
    }
}
