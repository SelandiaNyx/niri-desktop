//! Read-only `/proc/<pid>` inspection and pure parsers for NiriDesk Studio.
//!
//! Responsibilities:
//! - Parse `/proc/<pid>/status`, `/proc/<pid>/stat`, and `/proc/<pid>/cgroup` cleanly with
//!   graceful defaults when fields are absent or malformed.
//! - Read `/proc/<pid>/exe` for details. Only read bounded arguments with a verified target.
//!
//! Boundaries & safety:
//! - Read-only and unprivileged; never sends signals or mutates process state.
//! - Uses `O_NOFOLLOW | O_NONBLOCK` + regular-file `fstat` for `/proc/<pid>/{status,stat,cgroup,cmdline}`
//!   virtual files; magic symlink `/proc/<pid>/exe` is read via `fs::read_link` and Bidi-sanitized.

use std::fs;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{ProcessTarget, TargetError};
use crate::system_ops::SystemOpsError;

const MAX_CMDLINE_BYTES: usize = 4096;
const MAX_CGROUP_PATH_BYTES: usize = 4096;
const MAX_PROC_META_BYTES: usize = 64 * 1024;

/// Re-export of the canonical 17-character Unicode Bidi/zero-width/BOM format character predicate.
pub(crate) use crate::text_sanitize::is_bidi_or_invisible_format as is_bidi_format_char;

/// Strip canonical 17-char Bidi format characters and control characters from single-line
/// untrusted metadata, turning `\t`/`\n`/`\r` into spaces and trimming outer ASCII spaces.
pub(crate) fn sanitize_display_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_space = false;
    for c in raw.chars() {
        if is_bidi_format_char(c) {
            continue;
        }
        if matches!(c, '\t' | '\n' | '\r') {
            if !out.is_empty() && !prev_space {
                out.push(' ');
                prev_space = true;
            }
            continue;
        }
        if c.is_control() {
            continue;
        }
        out.push(c);
        prev_space = c == ' ';
    }
    let trimmed = out.trim_matches(' ');
    if trimmed.len() == out.len() {
        out
    } else {
        trimmed.to_owned()
    }
}

/// Strip canonical 17-char Bidi format characters and non-layout control characters while
/// preserving `\n` and `\t` for multi-line inspection views (e.g. `systemctl cat`).
pub(crate) fn sanitize_multiline_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        if is_bidi_format_char(c) || (c.is_control() && !matches!(c, '\n' | '\t')) {
            continue;
        }
        out.push(c);
    }
    out
}

fn is_safe_proc_cgroup_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= MAX_CGROUP_PATH_BYTES
        && path.starts_with('/')
        && !path
            .chars()
            .any(|c| c.is_control() || is_bidi_format_char(c))
        && path
            .trim_matches('/')
            .split('/')
            .all(|seg| seg != "." && seg != "..")
}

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
    /// Retain the old wire layout. Normal detail queries always leave this field empty.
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
                let euid = match parts.next() {
                    Some(raw) => match raw.parse::<u32>() {
                        Ok(v) => v,
                        Err(_) => continue,
                    },
                    None => ruid,
                };
                if !out.has_uid {
                    out.uid = ruid;
                    out.euid = euid;
                    out.has_uid = true;
                }
            }
        } else if let Some(rest) = line.strip_prefix("Threads:") {
            if let Ok(threads) = rest.trim().parse::<u32>() {
                out.threads = threads;
            }
        } else if let Some(rest) = line.strip_prefix("State:") {
            let state = sanitize_display_text(rest);
            if !state.is_empty() {
                out.state = state;
            }
        } else if let Some(rest) = line.strip_prefix("Cpus_allowed_list:") {
            let list = sanitize_display_text(rest);
            if !list.is_empty() {
                out.cpus_allowed_list = list;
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
    let nice = after_paren
        .split_whitespace()
        .nth(16)?
        .parse::<i32>()
        .ok()?;
    (-20..=19).contains(&nice).then_some(nice)
}

/// Extract the primary cgroup v2 path (`0::<path>`) or first cgroup hierarchy path from
/// `/proc/<pid>/cgroup`, rejecting traversal segments, relative paths, and control/Bidi chars.
pub fn parse_proc_cgroup_path(cgroup_txt: &str) -> String {
    let mut fallback: Option<String> = None;
    for raw in cgroup_txt.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(v2) = line.strip_prefix("0::") {
            let p = v2.trim();
            return if is_safe_proc_cgroup_path(p) {
                p.to_string()
            } else {
                String::new()
            };
        }
        if fallback.is_none() {
            let mut parts = line.splitn(3, ':');
            if let (Some(_id), Some(_ctrl), Some(path)) = (parts.next(), parts.next(), parts.next())
            {
                let p = path.trim();
                if is_safe_proc_cgroup_path(p) {
                    fallback = Some(p.to_string());
                }
            }
        }
    }
    fallback.unwrap_or_default()
}

pub(super) fn read_proc_cmdline(cmdline_path: &Path) -> std::io::Result<Vec<u8>> {
    // Open once, reject links and special files. A permission denial must
    // never look like a valid process with an empty argument vector.
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(cmdline_path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    let mut buf = Vec::with_capacity(512);
    // A single lookahead byte distinguishes an exact fit from a prefix.
    // A nonempty vector of control characters is not a transient empty read.
    file.take(MAX_CMDLINE_BYTES as u64 + 1)
        .read_to_end(&mut buf)?;
    Ok(buf)
}

pub(super) fn display_arguments(buf: &[u8]) -> (String, bool) {
    let truncated = buf.len() > MAX_CMDLINE_BYTES;
    let mut prefix = &buf[..buf.len().min(MAX_CMDLINE_BYTES)];
    // A UTF-8 character cut at the limit is not a malformed argument.
    if truncated
        && let Err(error) = std::str::from_utf8(prefix)
        && error.error_len().is_none()
    {
        prefix = &prefix[..error.valid_up_to()];
    }
    let joined = prefix
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect::<Vec<_>>()
        .join(" ");
    (sanitize_display_text(&joined), truncated)
}

/// Only an explicit reveal request can read arguments. The procfs directory
/// descriptor pins the original task across both reads, including PID reuse.
/// The bounded display preview must never be used to construct a command.
pub fn inspect_process_arguments(target: ProcessTarget) -> Result<String, TargetError> {
    read_arguments(target, || true).map(|(text, _)| text)
}

pub(super) fn read_arguments(
    target: ProcessTarget,
    wanted: impl Fn() -> bool,
) -> Result<(String, bool), TargetError> {
    use std::os::fd::AsRawFd;
    let directory = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_PATH | libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(format!("/proc/{}", target.pid()))?;
    let cmdline = PathBuf::from(format!("/proc/self/fd/{}/cmdline", directory.as_raw_fd()));
    let verify = || {
        if !wanted() {
            return Err(TargetError::Changed);
        }
        target.verify()
    };
    let bytes = argument_preview(verify, || read_proc_cmdline(&cmdline))?;
    Ok(display_arguments(&bytes))
}

pub(super) fn argument_preview(
    mut verify: impl FnMut() -> Result<(), TargetError>,
    mut read: impl FnMut() -> std::io::Result<Vec<u8>>,
) -> Result<Vec<u8>, TargetError> {
    verify()?;
    let first = read();
    verify()?;
    // procfs can return zero bytes before a freshly spawned task has its
    // arguments available. Give the same verified task one more read on
    // this worker only. Never retry a permission error or a changed task.
    if matches!(&first, Ok(bytes) if bytes.is_empty())
        || matches!(&first, Err(e) if e.kind() == std::io::ErrorKind::WouldBlock)
    {
        std::thread::yield_now();
        verify()?;
        let next = read();
        verify()?;
        return next.map_err(TargetError::from);
    }
    first.map_err(TargetError::from)
}

/// Inspect detailed `/proc/<pid>` metadata (`status`, `stat`, `cgroup`, `exe`).
pub fn inspect_process_detail(pid: i32) -> Result<ProcessDetailInfo, SystemOpsError> {
    if pid <= 0 {
        return Err(SystemOpsError::Validation(format!("invalid PID {pid}")));
    }

    let proc_dir = PathBuf::from(format!("/proc/{pid}"));
    let status_txt = match crate::fs_safe::read_string_bounded_strict(
        &proc_dir.join("status"),
        MAX_PROC_META_BYTES,
        true,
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
        true,
    )
    .ok()
    .and_then(|s| parse_proc_stat_nice(&s))
    .unwrap_or(0);

    let cgroup_path = crate::fs_safe::read_string_bounded_strict(
        &proc_dir.join("cgroup"),
        MAX_PROC_META_BYTES,
        true,
    )
    .map(|s| parse_proc_cgroup_path(&s))
    .unwrap_or_default();

    let exe_path = fs::read_link(proc_dir.join("exe"))
        .ok()
        .map(|p| sanitize_display_text(&p.to_string_lossy()));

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
        cmdline: String::new(),
        vm_rss_kib: status.vm_rss_kib,
    })
}
