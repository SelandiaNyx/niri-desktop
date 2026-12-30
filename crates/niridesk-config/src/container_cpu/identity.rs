//! Process evidence for the running object. The inventory takes a pidfd
//! identity, the reviewer and the writer rebuild it, and the writer pins it
//! across its one write. A CLI PID, a comm string or a cgroup name alone
//! is insufficient. Never return arguments, environment or proc text.

use super::{Engine, Key, Stamp, changed, denied, unavailable, values::number};
use rustix::{
    fs::{CWD, Mode, OFlags, ResolveFlags, fstatfs, openat2},
    process::{Pid, PidfdFlags, geteuid, pidfd_open},
};
use std::{
    fs::{self, File},
    io::{self, Read},
    os::unix::fs::{FileTypeExt, MetadataExt},
};

const PIDFS_MAGIC: u64 = 0x5049_4446;
const PROC_MAGIC: u64 = 0x9fa0;

pub(super) fn proc_bytes(path: &str) -> io::Result<Vec<u8>> {
    // /proc/self is a link. All paths below instead start with a numeric
    // PID or a fixed procfs component. Never traverse a guest mount.
    let file = File::from(openat2(
        CWD,
        path,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?);
    if fstatfs(&file)?.f_type as u64 != PROC_MAGIC {
        return Err(denied());
    }
    let mut bytes = Vec::new();
    file.take(65537).read_to_end(&mut bytes)?;
    if bytes.len() > 65536 {
        return Err(unavailable());
    }
    Ok(bytes)
}

pub(super) fn text(pid: i32, leaf: &'static str) -> io::Result<String> {
    let bytes = proc_bytes(&format!("/proc/{pid}/{leaf}"))?;
    String::from_utf8(bytes).map_err(|_| unavailable())
}

pub(super) fn item<'a>(s: &'a str, key: &str) -> io::Result<&'a str> {
    let mut fields = s.lines().filter_map(|line| line.strip_prefix(key));
    let value = fields.next().ok_or_else(changed)?.trim();
    if fields.next().is_some() {
        return Err(changed());
    }
    Ok(value)
}

pub(super) fn pin(pid: i32, thread: bool) -> io::Result<File> {
    if pid <= 1 {
        return Err(denied());
    }
    // PIDFD_THREAD has the kernel ABI value O_EXCL. Older anonymous-inode
    // pidfds have no unique identity and cannot protect a stale selection.
    let flags = if thread {
        PidfdFlags::from_bits_retain(OFlags::EXCL.bits())
    } else {
        PidfdFlags::empty()
    };
    let file = File::from(pidfd_open(Pid::from_raw(pid).ok_or_else(denied)?, flags)?);
    if fstatfs(&file)?.f_type as u64 != PIDFS_MAGIC || file.metadata()?.ino() == 0 {
        return Err(unavailable());
    }
    Ok(file)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Birth {
    pub(super) pidfs: u64,
    pub(super) started: u64,
}

fn stat_fields(bytes: &[u8]) -> io::Result<(u64, u32)> {
    // The command between parentheses can contain ')' or non-UTF8 bytes.
    // Index only the numeric tail, field 22 (start) and 41 (policy).
    let start = bytes.iter().rposition(|&b| b == b')').ok_or_else(changed)?;
    let suffix = &bytes[start + 1..];
    let mut rest = std::str::from_utf8(suffix)
        .map_err(|_| changed())?
        .split_ascii_whitespace();
    let started = rest.nth(19).and_then(number).ok_or_else(changed)?;
    let policy = rest.nth(18).and_then(number).ok_or_else(changed)?;
    Ok((started, policy))
}

pub(super) fn task(pid: i32, thread: bool) -> io::Result<(Birth, u32)> {
    let file = pin(pid, thread)?;
    let pidfs = file.metadata()?.ino();
    let (started, policy) = stat_fields(&proc_bytes(&format!("/proc/{pid}/stat"))?)?;
    if pin(pid, thread)?.metadata()?.ino() != pidfs {
        return Err(changed());
    }
    Ok((Birth { pidfs, started }, policy))
}

#[derive(Clone, Copy)]
pub struct InventoryStart(u64);

impl InventoryStart {
    pub fn now() -> Self {
        let time = rustix::time::clock_gettime(rustix::time::ClockId::Boottime);
        let hz = rustix::param::clock_ticks_per_second();
        Self(
            (time.tv_sec as u64)
                .saturating_mul(hz)
                .saturating_add((time.tv_nsec as u64).saturating_mul(hz) / 1_000_000_000),
        )
    }

    pub fn capture(self, pid: u32) -> Option<Birth> {
        let (birth, _) = task(i32::try_from(pid).ok()?, false).ok()?;
        // No instance born during the list/inspect window can fill an
        // older row, even if the same numerical PID was recycled.
        (birth.started < self.0).then_some(birth)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Monitor {
    pid: i32,
    birth: Birth,
    program: Stamp,
    system_socket: Option<Stamp>,
}

#[cfg(test)]
impl Monitor {
    pub(super) fn sample(program: Stamp) -> Self {
        Self {
            pid: 14,
            birth: Birth {
                pidfs: 11,
                started: 8,
            },
            program,
            system_socket: Some(program),
        }
    }
}

fn flags(engine: Engine, id: &str, bytes: &[u8]) -> bool {
    let Some(bytes) = bytes.strip_suffix(&[0]) else {
        return false;
    };
    let mut args = bytes.split(|b| *b == 0);
    let Some(_program) = args.next() else {
        return false;
    };
    let Ok(text) = args.map(std::str::from_utf8).collect::<Result<Vec<_>, _>>() else {
        return false;
    };
    if matches!(engine, Engine::UserPodman(_)) {
        // conmon runs in the user's own delegation. A second container ID
        // option would make the meaning of the prefix ambiguous.
        return text.starts_with(&["--api-version", "1", "-c", id])
            && !text[4..].iter().any(|s| {
                s.starts_with("-c") || s.starts_with("--cid") || s.starts_with("--container-id")
            });
    }
    // containerd's shim exclusively owns this full task in Moby's namespace.
    // Reject proxy shims, positional operations and repeated/aliased flags.
    let mut args = text.into_iter();
    let (mut task, mut moby) = (false, false);
    while let Some(flag) = args.next() {
        match flag {
            "-namespace" if !moby && args.next() == Some("moby") => moby = true,
            "-id" if !task && args.next() == Some(id) => task = true,
            "-address" | "-publish-binary" | "-socket" | "-bundle"
                if args
                    .next()
                    .is_some_and(|s| !s.is_empty() && !s.starts_with('-')) => {}
            "-debug" => (),
            _ => return false,
        }
    }
    task && moby
}

fn socket() -> io::Result<Stamp> {
    let dir = fs::symlink_metadata("/run")?;
    let socket = fs::symlink_metadata("/run/docker.sock")?;
    if !dir.is_dir()
        || dir.uid() != 0
        || dir.mode() & 0o022 != 0
        || !socket.file_type().is_socket()
        || socket.uid() != 0
        || socket.mode() & 0o002 != 0
    {
        return Err(denied());
    }
    Ok(Stamp::of(&socket))
}

fn socket_member(status: &str, caller: u32, gid: u32) -> bool {
    let actor = caller.to_string();
    let group = gid.to_string();
    caller != 0
        && gid != 0
        && item(status, "Uid:").is_ok_and(|s| s.split_ascii_whitespace().eq([actor.as_str(); 4]))
        && (item(status, "Gid:")
            .is_ok_and(|s| s.split_ascii_whitespace().nth(1) == Some(group.as_str()))
            || item(status, "Groups:")
                .is_ok_and(|s| s.split_ascii_whitespace().any(|entry| entry == group)))
}

/// The broker grants the specific write, not access to a system engine
/// the caller could not already use. Require matching live credentials
/// on the submitting process. No user-provided parent PID or group list.
pub fn verify_system_actor(actor: u32) -> io::Result<()> {
    let parent = rustix::process::getppid().ok_or_else(denied)?;
    let pid = parent.as_raw_nonzero().get();
    let before = pin(pid, false)?;
    let node = socket()?;
    if node.mode & 0o020 == 0
        || !socket_member(&text(pid, "status")?, actor, node.gid)
        || Some(parent) != rustix::process::getppid()
        || pin(pid, false)?.metadata()?.ino() != before.metadata()?.ino()
    {
        return Err(denied());
    }
    Ok(())
}

pub(super) fn writer_access(key: &Key) -> bool {
    geteuid().as_raw() == key.engine.owner()
}

pub(super) fn monitor(key: &Key, parent: i32) -> io::Result<Monitor> {
    let (start, _) = task(parent, false)?;
    let status = text(parent, "status")?;
    let uid = key.engine.owner().to_string();
    if !item(&status, "Uid:")?
        .split_ascii_whitespace()
        .eq([uid.as_str(); 4])
        || item(&status, "NSpid:")? != parent.to_string()
    {
        return Err(denied());
    }

    let exe = match key.engine {
        Engine::UserPodman(_) => "/usr/bin/conmon",
        Engine::UserDocker(_) | Engine::SystemDocker => "/usr/bin/containerd-shim-runc-v2",
    };
    let file = File::from(openat2(
        CWD,
        exe,
        OFlags::PATH | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?);
    let program = Stamp::of(&file.metadata()?);
    if !file.metadata()?.is_file()
        || program.uid != 0
        || program.mode & 0o6022 != 0
        || program.mode & 0o111 == 0
    {
        return Err(denied());
    }
    // An unprivileged Docker client usually cannot stat a root process's
    // exe. The authorized side always compares inodes, never argv[0].
    if writer_access(key) && Stamp::of(&fs::metadata(format!("/proc/{parent}/exe"))?) != program {
        return Err(denied());
    }
    if !flags(
        key.engine,
        &key.id,
        &proc_bytes(&format!("/proc/{parent}/cmdline"))?,
    ) || task(parent, false)?.0 != start
    {
        return Err(denied());
    }
    let system_socket = (key.engine == Engine::SystemDocker)
        .then(socket)
        .transpose()?;
    Ok(Monitor {
        pid: parent,
        birth: start,
        program,
        system_socket,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_group_membership_from_a_different_caller_or_a_substring() {
        let s = "Uid:\t89 89 89 89\nGid: 37 37 37 37\nGroups: 33 42 501\n";
        assert!(socket_member(s, 89, 42) && socket_member(s, 89, 37));
        assert!(!socket_member(s, 90, 42) && !socket_member(s, 89, 3));
        assert!(!socket_member(s, 89, 0) && !socket_member(s, 0, 42));
    }
    #[test]
    fn exact_monitor_flags_cannot_select_a_different_task_or_runtime() {
        let docker = |args: &[u8]| flags(Engine::SystemDocker, "aaa", args);
        assert!(docker(
            b"shim\0-namespace\0moby\0-id\0aaa\0-address\0/run/cd.sock\0"
        ));
        for argv in [
            b"shim\0-namespace\0k8s.io\0-id\0aaa\0".as_slice(),
            b"shim\0-namespace\0moby\0-id\0aaa\0-id\0bbb\0",
            b"shim\0-namespace\0moby\0-id\0aaa\0-id=bbb\0",
            b"shim\0-namespace\0moby\0-id\0bbb\0",
            b"shim\0-namespace\0moby\0-id\0aaa",
        ] {
            assert!(!docker(argv));
        }
        let pod = |argv: &[u8]| flags(Engine::UserPodman(88), "aaa", argv);
        assert!(pod(b"conmon\0--api-version\x001\0-c\0aaa\0-u\0bbb\0"));
        assert!(!pod(b"conmon\0--api-version\x001\0-c\0aaa\0-c\0bbb\0"));
        assert!(!pod(b"conmon\0--api-version\x001\0-c\0aaa\0-cbbb\0"));
    }
}
