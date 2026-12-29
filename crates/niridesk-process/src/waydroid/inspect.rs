//! Read-only discovery shared by Studio and the scheduler. Start with the
//! cgroup membership file, never a process-name search or an untrusted PID.
//! A read-only observation is a candidate only. Privileged admission additionally
//! checks each actual namespace, rootfs, display owner and Android package UID.

use rustix::process::{Pid, PidfdFlags, pidfd_open};
use std::{fs, os::fd::OwnedFd, path::Path};

use super::{Error, MAX_TASKS, Mask, Snapshot, Target, Task, authority, cgroup::Group};
use crate::identity::{credentials, positive_pid, process_key, read_proc};

pub(super) struct Live {
    pub snapshot: Snapshot,
    pub group: Group,
    pub init: OwnedFd,
}

fn parse<'a>(text: &'a str, key: &str) -> Result<&'a str, Error> {
    let mut values = text.lines().filter_map(|line| line.strip_prefix(key));
    let value = values.next().ok_or(Error::Unverified)?;
    if values.next().is_some() {
        return Err(Error::Unverified);
    }
    Ok(value.trim())
}

fn guest_id(status: &str, pid: i32) -> Result<i32, Error> {
    let mut fields = parse(status, "NSpid:")?.split_ascii_whitespace();
    let host = fields.next().and_then(|s| s.parse().ok());
    let guest = fields
        .next()
        .and_then(|s| s.parse::<i32>().ok())
        .ok_or(Error::Unverified)?;
    // Never infer the namespace from a process name, ancestry, or cgroup alone.
    if host != Some(pid) || guest < 1 || fields.next().is_some() {
        return Err(Error::Unverified);
    }
    Ok(guest)
}

fn app_uid(status: &str, leader: i32) -> Result<u32, Error> {
    let uid = parse(status, "Uid:")?
        .split_ascii_whitespace()
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or(Error::Unverified)?;
    // AOSP Process.FIRST_APPLICATION_UID..LAST_APPLICATION_UID, user 0 only.
    // Neither system services nor isolated/secondary-user UIDs are app targets.
    if !(10_000..=19_999).contains(&uid) {
        return Err(Error::Unverified);
    }
    credentials(status, leader, uid).map_err(|_| Error::Unverified)?;
    Ok(uid)
}

fn package_matches(name: &str, argv0: &[u8]) -> bool {
    let Some(tail) = argv0.strip_prefix(name.as_bytes()) else {
        return false;
    };
    if tail.is_empty() {
        return true;
    }
    // Private Android subprocess names have the form package:service.
    // Never accept a prefix such as org.example.game.dev or a command path.
    tail.strip_prefix(b":").is_some_and(|part| {
        !part.is_empty()
            && part.len() <= 255
            && part
                .iter()
                .all(|c| c.is_ascii_alphanumeric() || matches!(*c, b'.' | b'_' | b'-'))
    })
}

fn argv0(path: &Path) -> Result<Vec<u8>, Error> {
    let mut bytes = niridesk_fs::read_bytes_bounded_strict(&path.join("cmdline"), 64 * 1024, true)
        .map_err(|_| Error::Denied)?;
    if let Some(end) = bytes.iter().position(|&b| b == 0) {
        bytes.truncate(end);
    }
    Ok(bytes)
}

fn exact_group(cgroup: &str, name: &str) -> bool {
    cgroup.trim_end_matches('\n').strip_prefix("0::") == Some(name)
}

fn member(dir: &Path, id: i32, name: &str) -> Result<(String, i32), Error> {
    let cgroup = read_proc(&dir.join("cgroup")).map_err(|_| Error::Changed)?;
    if !exact_group(&cgroup, name) {
        return Err(Error::Unverified);
    }
    let status = read_proc(&dir.join("status")).map_err(|_| Error::Changed)?;
    let guest = guest_id(&status, id)?;
    Ok((status, guest))
}

pub(super) fn handle(pid: Pid, thread: bool) -> Result<(OwnedFd, u64), Error> {
    // linux/pidfd.h: PIDFD_THREAD == O_EXCL. Never degrade to an anonymous
    // pidfd inode, or a leader handle when checking an individual worker.
    let flags = if thread {
        PidfdFlags::from_bits_retain(rustix::fs::OFlags::EXCL.bits())
    } else {
        PidfdFlags::empty()
    };
    let fd = pidfd_open(pid, flags).map_err(|e| match e {
        rustix::io::Errno::SRCH => Error::Changed,
        _ => Error::Unsupported,
    })?;
    let key = process_key(&fd).map_err(|_| Error::Unsupported)?;
    if key == 0 {
        return Err(Error::Unsupported);
    }
    Ok((fd, key))
}

fn checked_pid(id: i32) -> Result<Pid, Error> {
    positive_pid(id).map_err(|_| Error::Unverified)
}

fn collect_tasks<T>(
    snapshot: &mut Snapshot,
    name: &str,
    root: &Path,
    leader: i32,
    uid: u32,
    pin: &impl Fn(Pid, bool) -> Pinned<T>,
) -> Result<(), Error> {
    if snapshot.uid != 0 && snapshot.uid != uid {
        return Err(Error::Unverified);
    }
    snapshot.uid = uid;
    let mut saw_leader = false;
    for task in fs::read_dir(root.join("task")).map_err(|_| Error::Denied)? {
        if snapshot.tasks.len() == MAX_TASKS {
            return Err(Error::Unsupported);
        }
        let entry = task.map_err(|_| Error::Changed)?;
        let host = entry
            .file_name()
            .to_str()
            .and_then(|s| s.parse().ok())
            .ok_or(Error::Changed)?;
        let pid = checked_pid(host)?;
        let (_handle, key) = pin(pid, true)?;
        let (status, guest) = member(&entry.path(), host, name)?;
        if guest <= 1 || app_uid(&status, leader)? != uid {
            return Err(Error::Unverified);
        }
        let mask = Mask::parse(parse(&status, "Cpus_allowed_list:")?)?;
        Mask::select(&mask.0, &snapshot.scope.effective.0)?;
        if pin(pid, true)?.1 != key {
            return Err(Error::Changed);
        }
        saw_leader |= host == leader;
        snapshot.tasks.push(Task {
            leader,
            host,
            guest,
            key,
            mask,
        });
    }
    if !saw_leader {
        return Err(Error::Changed);
    }
    Ok(())
}

pub(super) fn observe(target: &Target, caller: Option<u32>) -> Result<Live, Error> {
    let group = Group::discover()?;
    if caller.is_some() {
        group.lock()?;
    }
    let (snapshot, init) = scan(&group, target, caller)?;
    Ok(Live {
        group,
        snapshot,
        init,
    })
}

/// Re-use the pinned cgroup while holding its lock, including across rollback.
/// No second writer may mistake a recycled path for the original directory.
pub(super) fn scan(
    group: &Group,
    target: &Target,
    caller: Option<u32>,
) -> Result<(Snapshot, OwnedFd), Error> {
    let boot =
        read_proc(Path::new("/proc/sys/kernel/random/boot_id")).map_err(|_| Error::Denied)?;
    let mut snapshot = Snapshot {
        target: target.clone(),
        boot: boot.trim().to_owned(),
        group: group.inode,
        init: 0,
        scope: group.scope()?,
        uid: 0,
        tasks: Vec::new(),
    };
    let members = group.members()?;
    let (pid, fd) = collect(
        &mut snapshot,
        group.name,
        &members,
        Path::new("/proc"),
        &handle,
    )?;
    snapshot.check_size()?;
    if let Some(caller) = caller {
        authority::verify(caller, pid, &members, &snapshot)?;
        // Reject a concurrently modified or newly delegated payload. The
        // post-write pass performs the same check while rollback is possible.
        if members != group.members()? {
            return Err(Error::Changed);
        }
    }
    if handle(checked_pid(pid)?, false)?.1 != snapshot.init || group.scope()? != snapshot.scope {
        return Err(Error::Changed);
    }
    Ok((snapshot, fd))
}

type Pinned<T> = Result<(T, u64), Error>;

/// Sample only members reported by the pinned cgroup. Both inputs are fixed
/// kernel primitives in production. Tests substitute a private proc tree and a
/// deterministic handle source, never a real running app or process namespace.
fn collect<T>(
    snapshot: &mut Snapshot,
    name: &str,
    members: &[i32],
    procfs: &Path,
    pin: &impl Fn(Pid, bool) -> Pinned<T>,
) -> Result<(i32, T), Error> {
    let mut init = None;
    for &host in members {
        // Pin *before* the first procfs read. A PID recycled even between
        // reading its argv and discovering its threads invalidates this scan.
        let pid = checked_pid(host)?;
        let (fd, key) = pin(pid, false)?;
        let root = procfs.join(host.to_string());
        let (status, guest) = member(&root, host, name)?;
        if guest == 1 {
            if init.is_some()
                || credentials(&status, host, 0).is_err()
                || !matches!(argv0(&root)?.as_slice(), b"/init" | b"/system/bin/init")
            {
                return Err(Error::Unverified);
            }
            init = Some((host, fd));
            snapshot.init = key;
        } else if let Target::Package(package) = &snapshot.target
            && package_matches(package, &argv0(&root)?)
        {
            let package = package.clone();
            let uid = app_uid(&status, host)?;
            collect_tasks(snapshot, name, &root, host, uid, pin)?;
            if !package_matches(&package, &argv0(&root)?) {
                return Err(Error::Changed);
            }
        }
        if pin(pid, false)?.1 != key {
            return Err(Error::Changed);
        }
    }
    let init = init.ok_or(Error::Unverified)?;
    if matches!(snapshot.target, Target::Package(_)) && snapshot.tasks.is_empty() {
        return Err(Error::NotRunning);
    }
    snapshot.tasks.sort_unstable_by_key(|task| task.host);
    if snapshot.tasks.windows(2).any(|w| w[0].host == w[1].host) {
        return Err(Error::Changed);
    }
    Ok(init)
}

#[cfg(test)]
mod tests;
