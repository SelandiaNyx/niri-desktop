//! Bounded per-process `/proc/<pid>/io` and `/proc/<pid>/fd` inspector (`<= 256` entries).
//!
//! - **What this file owns**: [`inspect_process_resources`] and [`inspect_process_resources_in`].
//! - **Explicitly does NOT own**: Socket table parsing (`process_sockets.rs`) or NIC/disk deltas.
//! - **Safety boundaries**: `EACCES`/`EPERM` cleanly yield `PermissionDenied`; FD scans cap at
//!   `MAX_PROCESS_FD_INSPECT` (`256`, `truncated = true`) and `MAX_PROCESS_FD_DIR_SCAN` (`4096`).

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::Path;

use super::net_disk_sampler::sanitize_single_line;
use super::process_sockets::{
    FdCategory, OpenFdBreakdown, OpenFdEntry, ProcessFdAccess, ProcessIoAccess,
    ProcessResourceInspection, categorize_fd_target, complete_io, task_sockets,
};
use super::types::{
    MAX_DEVICE_PATHS_LISTED, MAX_NOTABLE_FILES_LISTED, MAX_PROCESS_FD_DIR_SCAN,
    MAX_PROCESS_FD_INSPECT,
};

/// Byte ceiling for `/proc/<pid>/io` (small key-value table, well above typical ~200 B).
const MAX_PROC_IO_BYTES: usize = 64 * 1024;
/// Display character cap for sanitized `/proc/<pid>/fd/*` symlink targets.
const MAX_FD_TARGET_CHARS: usize = 512;

/// Inspect per-process `/proc/<pid>/io`, `/proc/<pid>/fd` (max 256), and resolved TCP/UDP sockets
/// on the live `/proc` filesystem, degrading cleanly on `EACCES` for root-owned processes.
pub fn inspect_process_resources(pid: i32) -> ProcessResourceInspection {
    inspect_process_resources_in(pid, Path::new("/proc"))
}

/// Inspect per-process I/O, FDs, and sockets under an arbitrary `proc_root` (enabling temp-dir tests).
pub fn inspect_process_resources_in(pid: i32, proc_root: &Path) -> ProcessResourceInspection {
    if pid <= 0 {
        return ProcessResourceInspection {
            pid,
            io: ProcessIoAccess::NotFound,
            fds: ProcessFdAccess::NotFound,
        };
    }

    let pid_dir = proc_root.join(pid.to_string());
    inspect_resources_at(pid, &pid_dir)
}

/// Studio holds a descriptor for a particular task directory. Do not open
/// another process by its numeric PID while that observation is active.
pub(crate) fn inspect_resources_at(pid: i32, pid_dir: &Path) -> ProcessResourceInspection {
    let io_access = match crate::fs_safe::read_string_bounded_strict(
        &pid_dir.join("io"),
        MAX_PROC_IO_BYTES,
        true,
    ) {
        Ok(raw) => complete_io(&raw).map_or(ProcessIoAccess::NotFound, ProcessIoAccess::Available),
        Err(err) if is_permission_err(&err) => ProcessIoAccess::PermissionDenied,
        Err(_) => ProcessIoAccess::NotFound,
    };

    let fds_access = inspect_pid_fds_in(pid_dir);

    ProcessResourceInspection {
        pid,
        io: io_access,
        fds: fds_access,
    }
}

fn is_permission_err(err: &io::Error) -> bool {
    err.kind() == io::ErrorKind::PermissionDenied
        || matches!(err.raw_os_error(), Some(libc::EACCES | libc::EPERM))
}

fn inspect_pid_fds_in(pid_dir: &Path) -> ProcessFdAccess {
    let fd_dir = pid_dir.join("fd");
    let entries = match fs::read_dir(&fd_dir) {
        Ok(rd) => rd,
        Err(err) if is_permission_err(&err) => return ProcessFdAccess::PermissionDenied,
        Err(_) => return ProcessFdAccess::NotFound,
    };

    // Bound the directory iteration too, even on malformed directory
    // entries. A racing close or a denied link makes the sample partial.
    let mut truncated = false;
    let mut saw_perm_denied = false;
    let mut candidates = Vec::new();
    for (index, entry) in entries.enumerate() {
        if index >= MAX_PROCESS_FD_DIR_SCAN {
            truncated = true;
            break;
        }
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) => {
                saw_perm_denied |= is_permission_err(&err);
                truncated = true;
                continue;
            }
        };
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !name.bytes().all(|b| b.is_ascii_digit()) || (name.starts_with('0') && name.len() > 1) {
            continue;
        }
        if let Ok(fd) = name.parse::<i32>() {
            candidates.push(fd);
        }
    }
    candidates.sort_unstable();
    if candidates.len() > MAX_PROCESS_FD_INSPECT {
        truncated = true;
        candidates.truncate(MAX_PROCESS_FD_INSPECT);
    }

    let mut wanted = HashSet::new();
    let mut raw_links = Vec::with_capacity(candidates.len());
    for fd in candidates {
        match fs::read_link(fd_dir.join(fd.to_string())) {
            Ok(path) => {
                let target = path.to_string_lossy().into_owned();
                let (category, inode) = categorize_fd_target(&target);
                if let Some(inode) = inode.filter(|i| *i != 0) {
                    wanted.insert(inode);
                }
                raw_links.push((fd, target, category, inode));
            }
            Err(err) => {
                saw_perm_denied |= is_permission_err(&err);
                truncated = true;
            }
        }
    }
    if raw_links.is_empty() && saw_perm_denied {
        return ProcessFdAccess::PermissionDenied;
    }
    if raw_links.is_empty() && truncated {
        return ProcessFdAccess::NotFound;
    }

    let socket_table = task_sockets(pid_dir, &wanted);
    let mut breakdown = OpenFdBreakdown {
        truncated,
        ..OpenFdBreakdown::default()
    };
    let mut seen_devices = HashSet::new();
    let mut seen_files = HashSet::new();
    let mut seen_sockets = HashSet::new();

    for (fd, raw_target, category, socket_inode) in raw_links {
        // The task is pinned, but it can reuse its own FD numbers at any
        // time. Check a socket again after the potentially slow table read.
        if category == FdCategory::Socket
            && !fs::read_link(fd_dir.join(fd.to_string()))
                .is_ok_and(|now| now == Path::new(&raw_target))
        {
            breakdown.truncated = true;
            continue;
        }
        let socket = socket_inode.and_then(|ino| socket_table.get(&ino).cloned());
        let target = sanitize_single_line(&raw_target, MAX_FD_TARGET_CHARS).unwrap_or_default();

        match category {
            FdCategory::RegularFile => {
                breakdown.regular_files += 1;
                let clean = target.trim_end_matches(" (deleted)").to_string();
                if !clean.is_empty()
                    && breakdown.notable_files.len() < MAX_NOTABLE_FILES_LISTED
                    && seen_files.insert(clean.clone())
                {
                    breakdown.notable_files.push(clean);
                }
            }
            FdCategory::Pipe => {
                breakdown.pipes += 1;
            }
            FdCategory::Socket => {
                breakdown.sockets += 1;
                if let Some(ref sock) = socket
                    && seen_sockets.insert((sock.inode, sock.protocol))
                {
                    breakdown.resolved_sockets.push(sock.clone());
                }
            }
            FdCategory::AnonInode => {
                breakdown.anon_inodes += 1;
                let lower = raw_target.to_ascii_lowercase();
                if lower.contains("eventpoll") || lower.contains("epoll") {
                    breakdown.epoll_count += 1;
                } else if lower.contains("eventfd") {
                    breakdown.eventfd_count += 1;
                }
            }
            FdCategory::Device => {
                breakdown.devices += 1;
                if !target.is_empty()
                    && breakdown.device_paths.len() < MAX_DEVICE_PATHS_LISTED
                    && seen_devices.insert(target.clone())
                {
                    breakdown.device_paths.push(target.clone());
                }
            }
            FdCategory::Other => {
                breakdown.other += 1;
            }
        }

        breakdown.entries.push(OpenFdEntry {
            fd,
            category,
            target,
            socket_inode,
            socket,
        });
    }

    breakdown.scanned_total = breakdown.entries.len();
    if breakdown.scanned_total == 0 && breakdown.truncated {
        return ProcessFdAccess::NotFound;
    }

    breakdown.resolved_sockets.sort_by(|a, b| {
        a.state
            .rank()
            .cmp(&b.state.rank())
            .then_with(|| a.protocol.cmp(&b.protocol))
            .then_with(|| a.local_endpoint.cmp(&b.local_endpoint))
            .then_with(|| a.remote_endpoint.cmp(&b.remote_endpoint))
    });

    ProcessFdAccess::Available(breakdown)
}
