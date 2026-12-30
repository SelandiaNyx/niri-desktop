//! Read-only identity and on-demand task inspection, including processes
//! owned by other users. The sampler retains no descriptors per row. Only
//! a worker holds the selected proc directory while collecting details.
//! This module never reads argv, authorizes an action or requests elevation.

use std::fs;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use niridesk_process::{ProcessTarget, TargetError, stat_counters};

use super::{parse_proc_stat_nice, sanitize_display_text};
use crate::fs_safe::read_string_bounded_strict;
use crate::resource_io::{ProcessResourceInspection, inspect_resources_at};

const MAX_FIELD_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy)]
pub struct ProcessObservation {
    pid: i32,
    user_ids: [u32; 4],
    start_ticks: u64,
    directory_inode: u64,
    // Retain the stronger identity checks where the user already had a
    // control target. A read-only observation can never return that handle.
    target: Option<ProcessTarget>,
}

/// Missing values stay absent. In particular zero nice and zero resident
/// bytes are real values, not safe substitutes for unavailable information.
pub struct ProcessInspection {
    pub pid: i32,
    pub ppid: i32,
    pub threads: Option<u32>,
    pub nice: Option<i32>,
    pub state: Option<char>,
    pub cpus: Option<String>,
    pub cgroup: Option<String>,
    pub executable: Option<String>,
    pub rss_kib: Option<u64>,
    pub resources: ProcessResourceInspection,
}

impl ProcessObservation {
    pub(crate) fn sampled(
        pid: i32,
        user_ids: [u32; 4],
        start_ticks: u64,
        directory_inode: u64,
        target: Option<ProcessTarget>,
    ) -> Self {
        Self {
            pid,
            user_ids,
            start_ticks,
            directory_inode,
            target,
        }
    }

    pub fn pid(self) -> i32 {
        self.pid
    }

    pub fn inspect(self) -> Result<ProcessInspection, TargetError> {
        let root = Path::new("/proc");
        self.inspect_at(root)
    }

    fn inspect_at(self, root: &Path) -> Result<ProcessInspection, TargetError> {
        if self.pid <= 0 || self.directory_inode <= 1 {
            return Err(TargetError::Protected);
        }
        let path = root.join(self.pid.to_string());
        let directory = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)?;
        if directory.metadata()?.ino() != self.directory_inode {
            return Err(TargetError::Changed);
        }
        // Keep all descendant reads relative to the open directory. A PID
        // reused during an FD walk cannot redirect individual files to a
        // replacement task. Drop the descriptor only after final validation.
        let pin = PathBuf::from(format!("/proc/self/fd/{}", directory.as_raw_fd()));
        let (ppid, stat, status) = self.verify(&pin)?;
        // Show the same complete cgroup identity as the task list. A
        // malformed or ambiguous hierarchy must not look actionable.
        let mut membership = String::new();
        let cgroup =
            crate::process_tree::membership::read_path(&pin.join("cgroup"), &mut membership)
                .ok()
                .flatten()
                .map(str::to_owned);
        let executable = fs::read_link(pin.join("exe"))
            .ok()
            .map(|p| sanitize_display_text(&p.to_string_lossy()))
            .filter(|s| !s.is_empty());
        let resources = inspect_resources_at(self.pid, &pin);
        self.verify(&pin)?;
        if fs::metadata(&path)?.ino() != self.directory_inode {
            return Err(TargetError::Changed);
        }

        Ok(ProcessInspection {
            pid: self.pid,
            ppid,
            threads: unique_field(&status, "Threads:")
                .and_then(|s| s.parse().ok())
                .filter(|n| *n > 0),
            nice: parse_proc_stat_nice(&stat),
            state: unique_field(&status, "State:").and_then(|s| s.chars().next()),
            cpus: unique_field(&status, "Cpus_allowed_list:").and_then(complete_cpus),
            cgroup,
            executable,
            rss_kib: rss(&status),
            resources,
        })
    }

    fn verify(self, pin: &Path) -> Result<(i32, String, String), TargetError> {
        if let Some(target) = self.target {
            if target.pid() != self.pid {
                return Err(TargetError::Changed);
            }
            target.verify()?;
        }
        let stat = read_string_bounded_strict(&pin.join("stat"), MAX_FIELD_BYTES, true)?;
        let status = read_string_bounded_strict(&pin.join("status"), MAX_FIELD_BYTES, true)?;
        let (ppid, _, start) = stat_counters(&stat).ok_or(TargetError::Changed)?;
        let tgid = unique_field(&status, "Tgid:").and_then(|s| s.parse::<i32>().ok());
        let ids = unique_field(&status, "Uid:").and_then(Self::user_ids);
        if start != self.start_ticks
            || tgid != Some(self.pid)
            || ids != Some(self.user_ids)
            || ppid < 0
        {
            return Err(TargetError::Changed);
        }
        Ok((ppid, stat, status))
    }
    /// Linux reports real, effective, saved and filesystem UIDs. A valid
    /// read-only entry can have four different IDs. Require the same tuple
    /// throughout, and let the kernel enforce access to individual files.
    pub(crate) fn user_ids(raw: &str) -> Option<[u32; 4]> {
        let mut fields = raw.split_ascii_whitespace();
        let mut ids = [0; 4];
        for value in &mut ids {
            *value = fields.next()?.parse().ok()?;
        }
        fields.next().is_none().then_some(ids)
    }
}

fn complete_cpus(raw: &str) -> Option<String> {
    let cpus = crate::system_ops::parse_linux_cpulist(raw);
    // The tolerant parser skips invalid ranges. Keep the preset inactive
    // if the mask does not round-trip to the canonical kernel form.
    (!cpus.is_empty() && crate::system_ops::format_linux_cpulist(&cpus) == raw)
        .then(|| raw.to_owned())
}

fn unique_field<'a>(raw: &'a str, field: &str) -> Option<&'a str> {
    let mut values = raw.lines().filter_map(|line| line.strip_prefix(field));
    let value = values.next()?;
    values.next().is_none().then(|| value.trim())
}

fn rss(raw: &str) -> Option<u64> {
    let mut words = unique_field(raw, "VmRSS:")?.split_whitespace();
    let kib = words.next()?.parse().ok()?;
    (words.next()? == "kB" && words.next().is_none()).then_some(kib)
}

#[cfg(test)]
mod tests;
