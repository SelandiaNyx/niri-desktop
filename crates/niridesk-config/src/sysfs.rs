//! Shared kernel mount checks for authenticated, one-attribute changes.
//! USB, battery, platform and CPU policies select fixed leaf names. Live
//! probing and the helper use the same owner, mount and sleep checks.
//! Neither the caller nor a configuration file supplies a sysfs path.

use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, StatVfsMountFlags, fstatfs, openat2};
use std::{
    fs::File,
    io::{self, ErrorKind, Read},
    os::unix::fs::MetadataExt,
};

const SYSFS_MAGIC: u64 = 0x6265_6572;
const MAX_VALUE: u64 = 4096;
pub(crate) const DIRECT: ResolveFlags = ResolveFlags::BENEATH
    .union(ResolveFlags::NO_XDEV)
    .union(ResolveFlags::NO_SYMLINKS);
pub(crate) const DIR: OFlags = OFlags::DIRECTORY.union(OFlags::CLOEXEC);
pub(crate) type Identity = (u64, u64);

pub(crate) fn denied() -> io::Error {
    ErrorKind::PermissionDenied.into()
}
pub(crate) fn changed() -> io::Error {
    ErrorKind::AlreadyExists.into()
}

pub(crate) fn identity(file: &File) -> io::Result<Identity> {
    let meta = file.metadata()?;
    Ok((meta.dev(), meta.ino()))
}

pub(crate) struct Sysfs {
    pub(crate) sys: File,
    pub(crate) uid: u32,
    pub(crate) gid: u32,
    pub(crate) writable: bool,
}

impl Sysfs {
    pub(crate) fn system() -> io::Result<Self> {
        let sys = File::from(openat2(
            CWD,
            "/sys",
            DIR | OFlags::PATH,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS,
        )?);
        let fs = fstatfs(&sys)?;
        if fs.f_type as u64 != SYSFS_MAGIC || sys.metadata()?.uid() != 0 {
            return Err(denied());
        }
        let writable = fs.f_flags as u64 & StatVfsMountFlags::RDONLY.bits() == 0;
        Ok(Self {
            sys,
            uid: 0,
            gid: 0,
            writable,
        })
    }

    pub(crate) fn node(&self, dir: &File, leaf: &'static str, write: bool) -> io::Result<File> {
        let access = if write {
            OFlags::WRONLY
        } else {
            OFlags::RDONLY
        };
        let file = File::from(openat2(
            dir,
            leaf,
            access | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOFOLLOW,
            Mode::empty(),
            DIRECT,
        )?);
        let m = file.metadata()?;
        if !m.is_file()
            || m.uid() != self.uid
            || m.gid() != self.gid
            || m.nlink() != 1
            || m.mode() & 0o7022 != 0
            || (write && (!self.writable || m.mode() & 0o200 == 0))
        {
            return Err(denied());
        }
        Ok(file)
    }

    pub(crate) fn read(&self, dir: &File, leaf: &'static str) -> Option<String> {
        bytes(&self.node(dir, leaf, false).ok()?).ok()
    }

    /// USB Persist may keep the same kernel instance across a sleep cycle
    /// even when disconnected hardware was exchanged. Invalidate pending
    /// consent and undo on every observed transition (including failed
    /// suspend attempts). Optional counters improve the bound but do not
    /// turn device descriptors into authenticated physical identities.
    pub(crate) fn sleep_counters(&self) -> [Option<u64>; 2] {
        ["power/suspend_stats/success", "power/suspend_stats/fail"].map(|path| {
            let file = self.node(&self.sys, path, false).ok()?;
            if file.metadata().ok()?.mode() & 0o004 == 0 {
                return None;
            }
            let raw = bytes(&file).ok()?;
            raw.bytes()
                .all(|b| b.is_ascii_digit())
                .then(|| raw.parse().ok())
                .flatten()
        })
    }
}

pub(crate) fn bytes(file: &File) -> io::Result<String> {
    let mut s = String::new();
    file.take(MAX_VALUE + 1).read_to_string(&mut s)?;
    if s.len() as u64 > MAX_VALUE || s.contains('\0') {
        return Err(denied());
    }
    if s.ends_with('\n') {
        s.pop();
    }
    Ok(s)
}
