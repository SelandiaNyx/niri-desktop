//! Read-only `/proc/<pid>` inspection and pure parsers for NiriDesk Studio.
//!
//! Responsibilities:
//! - Parse `/proc/<pid>/status`, `/proc/<pid>/stat`, and `/proc/<pid>/cgroup` cleanly with
//!   graceful defaults when fields are absent or malformed.
//! - Read `/proc/<pid>/cmdline` with a bounded byte cap (`MAX_CMDLINE_BYTES`) and `/proc/<pid>/exe`.
//!
//! Boundaries & safety:
//! - Read-only and unprivileged; never sends signals or mutates process state.
//! - Intentionally opens `/proc/*` pseudo-files without `O_NOFOLLOW` because procfs entries and
//!   magic symlinks (e.g. `exe`) are kernel-managed virtual files rather than user-writable paths.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::system_ops::SystemOpsError;

const MAX_CMDLINE_BYTES: usize = 4096;
const MAX_PROC_META_BYTES: usize = 64 * 1024;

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

    let mut status = parse_proc_status_fields(&status_txt);
    if status.state.is_empty() {
        status.state = "unknown".to_string();
    }

    let nice = crate::fs_safe::read_string_bounded_strict(
        &proc_dir.join("stat"),
        MAX_PROC_META_BYTES,
        false,
    )
    .ok()
    .and_then(|s| parse_proc_stat_nice(&s))
    .unwrap_or(0);

    let cgroup_path = crate::fs_safe::read_string_bounded_strict(
        &proc_dir.join("cgroup"),
        MAX_PROC_META_BYTES,
        false,
    )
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
