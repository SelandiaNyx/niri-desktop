//! Bind a user action to one observed Linux thread-group leader. All signals use pidfd,
//! never a numeric PID fallback. The user's choice is a snapshot, not lasting authority.
//! Compare all four UIDs, executable device/inode, start time and pidfs ID (when present).
//! Executable names for the session guard come from procfs, not mutable comm or argv.

use std::{
    fs,
    os::{fd::OwnedFd, unix::fs::MetadataExt},
    path::Path,
};

use rustix::{
    fs::{fstat, fstatfs},
    process::{Pid, PidfdFlags, Signal, geteuid, getuid, pidfd_open, pidfd_send_signal},
};

use crate::TargetError;

// linux/magic.h PID_FS_MAGIC. Older kernels return the same anonymous inode for many
// different pidfds. Only on pidfs is st_ino useful for distinguishing same-tick forks.
const PID_FS_MAGIC: u64 = 0x5049_4446;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ProcessTarget {
    pub(crate) pid: i32,
    pub(crate) uid: u32,
    pub(crate) start_ticks: u64,
    pub(crate) exe_device: u64,
    pub(crate) exe_inode: u64,
    pub(crate) pidfs_id: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserSignal {
    Suspend,
    Resume,
    Terminate,
    Kill,
}

pub(crate) fn active_uid() -> Result<u32, TargetError> {
    let uid = getuid();
    if uid != geteuid() {
        return Err(TargetError::Protected);
    }
    Ok(uid.as_raw())
}

pub(crate) fn positive_pid(pid: i32) -> Result<Pid, TargetError> {
    if pid <= 1 || pid as u32 == std::process::id() {
        return Err(TargetError::Protected);
    }
    Pid::from_raw(pid).ok_or(TargetError::Invalid)
}

fn session_critical(exe: &Path) -> bool {
    let Some(name) = exe.file_name().and_then(|s| s.to_str()) else {
        return true;
    };
    // A package upgrade can unlink the running binary. Linux adds this suffix to
    // readlink(2). Keep the session protected during upgrades too.
    let name = name.strip_suffix(" (deleted)").unwrap_or(name);
    matches!(
        name,
        "niri"
            | "systemd"
            | "systemd-logind"
            | "dbus-daemon"
            | "dbus-broker"
            | "dbus-broker-launch"
            | "greetd"
            | "niridesk-lock"
            | "niridesk-studio"
            | "niridesk-shell"
            | "niridesk-greeter"
            | "niridesk-stage"
            | "niridesk-wallpaperd"
            | "niridesk-scheduler"
            | "niridesk-admin"
            | "niridesk-accounts"
    )
}

pub(crate) fn credentials(status: &str, tgid: i32, uid: u32) -> Result<(), TargetError> {
    let mut saw_uid = false;
    let mut saw_group = false;
    let mut saw_state = false;
    for line in status.lines() {
        if let Some(field) = line.strip_prefix("Uid:") {
            let mut ids = field.split_ascii_whitespace();
            // Real, effective, saved-set and filesystem credentials must all match.
            // Do not use a permissive diagnostic parser for control decisions.
            if saw_uid
                || !(0..4).all(|_| ids.next().and_then(|s| s.parse().ok()) == Some(uid))
                || ids.next().is_some()
            {
                return Err(TargetError::Protected);
            }
            saw_uid = true;
        } else if let Some(field) = line.strip_prefix("Tgid:") {
            if saw_group || field.trim().parse::<i32>().ok() != Some(tgid) {
                return Err(TargetError::Protected);
            }
            saw_group = true;
        } else if let Some(field) = line.strip_prefix("State:") {
            if saw_state {
                return Err(TargetError::Protected);
            }
            match field.split_ascii_whitespace().next() {
                Some("Z" | "X" | "x") => return Err(TargetError::Gone),
                Some("R" | "S" | "D" | "I" | "T" | "t" | "P" | "W") => saw_state = true,
                _ => return Err(TargetError::Protected),
            }
        }
    }
    if !saw_uid || !saw_group || !saw_state {
        return Err(TargetError::Protected);
    }
    Ok(())
}

/// Return PPID, total CPU ticks and start ticks from fields 4, 14+15 and 22. comm may
/// itself contain spaces, parentheses and even newlines. Only its final ')' is structural.
pub fn stat_counters(stat: &str) -> Option<(i32, u64, u64)> {
    let (_, rest) = stat.rsplit_once(") ")?;
    let mut fields = rest.split_ascii_whitespace();
    let ppid = fields.nth(1)?.parse().ok()?;
    let user: u64 = fields.nth(9)?.parse().ok()?;
    let system = fields.next()?.parse().ok()?;
    let start = fields.nth(6)?.parse().ok()?;
    Some((ppid, user.saturating_add(system), start))
}

pub(crate) fn read_proc(path: &Path) -> Result<String, TargetError> {
    Ok(niridesk_fs::read_string_bounded_strict(
        path,
        64 * 1024,
        true,
    )?)
}

pub(crate) fn process_key(fd: &OwnedFd) -> Result<u64, TargetError> {
    Ok(if fstatfs(fd)?.f_type as u64 == PID_FS_MAGIC {
        fstat(fd)?.st_ino
    } else {
        0
    })
}

impl ProcessTarget {
    pub const fn pid(self) -> i32 {
        self.pid
    }

    /// Use while building a list only. Never create a new target from an old row's PID
    /// inside an activation callback, including the second click of a confirmation.
    pub fn observe(pid: i32) -> Result<Self, TargetError> {
        let fd = pidfd_open(positive_pid(pid)?, PidfdFlags::empty())?;
        Self::read(pid, active_uid()?, &fd, None)
    }

    /// Bind a procfs row to its original lifetime. Read stat before status so a
    /// PID reused while gathering the display name cannot receive the old row.
    /// The current pidfd and start time must still match inside from_sample.
    pub fn from_stat_sample(pid: i32, stat: &str, status: &str) -> Result<Self, TargetError> {
        if !stat.starts_with(&format!("{pid} (")) {
            return Err(TargetError::Changed);
        }
        let (_, _, start_ticks) = stat_counters(stat).ok_or(TargetError::Changed)?;
        Self::from_sample(pid, start_ticks, status)
    }

    /// Reuse the sampler's stat and status buffers. Subsequent operations *always*
    /// read fresh kernel credentials. Even fabricated samples do not grant access.
    pub fn from_sample(pid: i32, start_ticks: u64, status: &str) -> Result<Self, TargetError> {
        let uid = active_uid()?;
        credentials(status, pid, uid)?;
        let fd = pidfd_open(positive_pid(pid)?, PidfdFlags::empty())?;
        Self::read(pid, uid, &fd, Some(start_ticks))
    }

    fn read(pid: i32, uid: u32, fd: &OwnedFd, sample: Option<u64>) -> Result<Self, TargetError> {
        let root = format!("/proc/{pid}");
        let root = Path::new(&root);
        if sample.is_none() {
            credentials(&read_proc(&root.join("status"))?, pid, uid)?;
        }
        let exe = root.join("exe");
        let meta = fs::metadata(&exe)?;
        if !meta.is_file() || session_critical(&fs::read_link(exe)?) {
            return Err(TargetError::Protected);
        }
        let stat = read_proc(&root.join("stat"))?;
        let (_, _, start_ticks) = stat_counters(&stat).ok_or(TargetError::Changed)?;
        if sample.is_some_and(|ticks| ticks != start_ticks) {
            return Err(TargetError::Changed);
        }
        Ok(Self {
            pid,
            uid,
            start_ticks,
            exe_device: meta.dev(),
            exe_inode: meta.ino(),
            pidfs_id: process_key(fd)?,
        })
    }

    pub(crate) fn checked_handle(self, uid: u32) -> Result<OwnedFd, TargetError> {
        if self.uid != uid {
            return Err(TargetError::Protected);
        }
        // Open first: if the process dies during revalidation, the handle can never
        // signal its replacement, even on a kernel without unique pidfs identifiers.
        let fd = pidfd_open(positive_pid(self.pid)?, PidfdFlags::empty())?;
        if self != Self::read(self.pid, uid, &fd, None)? {
            return Err(TargetError::Changed);
        }
        Ok(fd)
    }

    /// Device/inode pair of the sampled executable. A read-only desktop
    /// label can look this up without opening /proc or launching an app on
    /// the UI thread. Never use the pair alone to authorize an operation.
    pub fn executable_key(self) -> (u64, u64) {
        (self.exe_device, self.exe_inode)
    }

    /// Compare the executable sampled from procfs with metadata obtained from
    /// an independent launch path. This is a matching hint only. Every operation
    /// still revalidates the complete process identity against a fresh pidfd.
    pub fn executable_matches(self, file: &fs::Metadata) -> bool {
        file.is_file() && self.exe_device == file.dev() && self.exe_inode == file.ino()
    }

    pub fn verify(self) -> Result<(), TargetError> {
        self.checked_handle(active_uid()?).map(drop)
    }

    pub fn signal(self, action: UserSignal) -> Result<(), TargetError> {
        let fd = self.checked_handle(active_uid()?)?;
        let signal = match action {
            UserSignal::Suspend => Signal::STOP,
            UserSignal::Resume => Signal::CONT,
            UserSignal::Terminate => Signal::TERM,
            UserSignal::Kill => Signal::KILL,
        };
        Ok(pidfd_send_signal(fd, signal)?)
    }
}
