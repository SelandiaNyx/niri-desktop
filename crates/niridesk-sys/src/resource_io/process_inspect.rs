//! Bounded per-process `/proc/<pid>/io` and `/proc/<pid>/fd` inspector (`<= 256` entries).
//!
//! - **What this file owns**: [`inspect_process_resources`] and [`inspect_process_resources_in`].
//! - **Explicitly does NOT own**: Socket table parsing (`process_sockets.rs`) or NIC/disk deltas.
//! - **Safety boundaries**: `EACCES`/`EPERM` cleanly yield `PermissionDenied`; FD scans cap at
//!   `MAX_PROCESS_FD_INSPECT` (`256`, `truncated = true`) and `MAX_PROCESS_FD_DIR_SCAN` (`4096`).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::net_disk_sampler::sanitize_single_line;
use super::process_sockets::{
    FdCategory, OpenFdBreakdown, OpenFdEntry, ProcessFdAccess, ProcessIoAccess,
    ProcessResourceInspection, categorize_fd_target, load_proc_net_socket_table_in,
    parse_proc_pid_io,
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
    let io_access =
        match crate::fs_safe::read_string_bounded_strict(&pid_dir.join("io"), MAX_PROC_IO_BYTES, false)
        {
            Ok(raw) => ProcessIoAccess::Available(parse_proc_pid_io(&raw)),
            Err(err) if is_permission_err(&err) => ProcessIoAccess::PermissionDenied,
            Err(_) => ProcessIoAccess::NotFound,
        };

    let fds_access = inspect_pid_fds_in(&pid_dir, proc_root);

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

fn inspect_pid_fds_in(pid_dir: &Path, proc_root: &Path) -> ProcessFdAccess {
    let fd_dir = pid_dir.join("fd");
    let entries = match fs::read_dir(&fd_dir) {
        Ok(rd) => rd,
        Err(err) if is_permission_err(&err) => return ProcessFdAccess::PermissionDenied,
        Err(_) => return ProcessFdAccess::NotFound,
    };

    let mut fd_candidates: Vec<(i32, PathBuf)> = Vec::new();
    let mut truncated = false;

    for entry in entries.flatten() {
        let Some(fd_num) = entry
            .file_name()
            .to_str()
            .and_then(|s| s.parse::<i32>().ok())
            .filter(|&n| n >= 0)
        else {
            continue;
        };
        if fd_candidates.len() >= MAX_PROCESS_FD_DIR_SCAN {
            truncated = true;
            break;
        }
        fd_candidates.push((fd_num, entry.path()));
    }

    fd_candidates.sort_by_key(|(fd, _)| *fd);
    if fd_candidates.len() > MAX_PROCESS_FD_INSPECT {
        truncated = true;
        fd_candidates.truncate(MAX_PROCESS_FD_INSPECT);
    }

    let mut raw_links: Vec<(i32, String)> = Vec::with_capacity(fd_candidates.len());
    let mut saw_perm_denied = false;
    let mut saw_socket = false;

    for (fd_num, path) in fd_candidates {
        match fs::read_link(&path) {
            Ok(target_path) => {
                let target = target_path.to_string_lossy().into_owned();
                if target.starts_with("socket:[") {
                    saw_socket = true;
                }
                raw_links.push((fd_num, target));
            }
            Err(err) if is_permission_err(&err) => {
                saw_perm_denied = true;
            }
            Err(_) => {
                // FD closed concurrently between `read_dir` and `read_link`.
            }
        }
    }

    if raw_links.is_empty() && saw_perm_denied {
        return ProcessFdAccess::PermissionDenied;
    }

    let socket_table = if saw_socket {
        load_proc_net_socket_table_in(proc_root)
    } else {
        HashMap::new()
    };

    let mut breakdown = OpenFdBreakdown {
        scanned_total: raw_links.len(),
        truncated,
        ..OpenFdBreakdown::default()
    };
    let mut seen_devices = HashSet::new();
    let mut seen_files = HashSet::new();
    let mut seen_sockets = HashSet::new();

    for (fd, raw_target) in raw_links {
        let (category, socket_inode) = categorize_fd_target(&raw_target);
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
