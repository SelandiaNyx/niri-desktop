//! Linux directory-relative I/O for reversible, bounded file changes.
//! A caller supplies an already selected absolute directory, an expected
//! owner, and a single basename. Neither symlinks nor magic links are
//! traversed. No fallback to unguarded pathname writes on older filesystems.
//! Authorization, allowed configuration paths and backup policy belong to
//! the domain. This module does not execute commands or parse user text.

use std::ffi::OsStr;
use std::fs::{File, Metadata};
use std::io::{self, ErrorKind, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use rustix::fs::{
    CWD, Mode, OFlags, ResolveFlags, fchmod, flistxattr_query, mkdirat, openat, openat2,
};
use rustix::io::Errno;

mod publish;
mod stage;
mod stream;
pub use stage::PrivateStage;
pub use stream::{PendingStream, StreamIdentity};
#[cfg(test)]
mod tests;

const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::CLOEXEC)
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK);

fn denied() -> io::Error {
    io::Error::new(
        ErrorKind::PermissionDenied,
        "unexpected configuration ownership, mode or links",
    )
}

fn changed() -> io::Error {
    io::Error::new(ErrorKind::AlreadyExists, "file changed since the preview")
}

fn basename(name: &OsStr) -> io::Result<()> {
    if Path::new(name).file_name() != Some(name) {
        return Err(io::Error::from(ErrorKind::InvalidInput));
    }
    Ok(())
}

/// Identity before a transaction. Both timestamps include nanoseconds. A
/// byte-identical external replacement is still a distinct edit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub dev: u64,
    pub ino: u64,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub mtime: (i64, i64),
    pub ctime: (i64, i64),
}

impl Stamp {
    fn of(meta: &Metadata, uid: u32) -> io::Result<Self> {
        if !meta.is_file()
            || meta.uid() != uid
            || meta.nlink() != 1
            || meta.mode() & 0o7777 & !0o755 != 0
            || meta.mode() & 0o400 == 0
        {
            return Err(denied());
        }
        Ok(Self {
            dev: meta.dev(),
            ino: meta.ino(),
            mode: meta.mode() & 0o7777,
            uid,
            gid: meta.gid(),
            mtime: (meta.mtime(), meta.mtime_nsec()),
            ctime: (meta.ctime(), meta.ctime_nsec()),
        })
    }
}

/// Deliberately avoid Debug for configuration contents.
#[derive(Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub data: Vec<u8>,
    pub stamp: Stamp,
}

impl Snapshot {
    fn read(file: &File, uid: u32, limit: usize) -> io::Result<Self> {
        let meta = file.metadata()?;
        let stamp = Stamp::of(&meta, uid)?;
        if meta.len() > limit as u64 {
            return Err(io::Error::from(ErrorKind::FileTooLarge));
        }
        // Replacing an inode would lose ACLs, labels or user metadata. Until
        // they can be reproduced exactly, leave such files entirely alone.
        match flistxattr_query(file) {
            Ok(0) | Err(Errno::OPNOTSUPP) => {}
            Ok(_) => return Err(denied()),
            Err(e) => return Err(e.into()),
        }
        let mut data = Vec::new();
        file.take((limit as u64).saturating_add(1))
            .read_to_end(&mut data)?;
        if data.len() as u64 != meta.len() || stamp != Stamp::of(&file.metadata()?, uid)? {
            return Err(changed());
        }
        Ok(Self { data, stamp })
    }

    /// renameat2 changes ctime on Linux. It must not be allowed to disguise
    /// a replacement inode, changed mode, mtime, owner or bytes.
    fn same_after_move(&self, previous: &Self) -> bool {
        self.data == previous.data
            && self.stamp
                == Stamp {
                    ctime: self.stamp.ctime,
                    ..previous.stamp
                }
    }
}

/// The path is retained only to detect parent replacement. All mutations
/// below operate on the pinned directory descriptor, even after a rename.
pub struct Directory {
    file: File,
    uid: u32,
    path: PathBuf,
}

impl Directory {
    pub fn open(path: &Path, uid: u32) -> io::Result<Self> {
        if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
            return Err(denied());
        }
        let fd = openat2(
            CWD,
            path,
            DIRECTORY,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS,
        )?;
        Self::checked(fd.into(), path.to_owned(), uid)
    }

    fn checked(file: File, path: PathBuf, uid: u32) -> io::Result<Self> {
        let meta = file.metadata()?;
        if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o022 != 0 {
            return Err(denied());
        }
        Ok(Self { file, path, uid })
    }

    /// Open exactly one child directory. For an existing child its mode
    /// will never be silently changed. Private children must already be 0700.
    pub fn child(&self, name: &OsStr, create: bool, private: bool) -> io::Result<Self> {
        basename(name)?;
        let mode = Mode::from_raw_mode(if private { 0o700 } else { 0o755 });
        let mut made = false;
        if create {
            match mkdirat(&self.file, name, mode) {
                Ok(()) => made = true,
                Err(Errno::EXIST) => {}
                Err(e) => return Err(e.into()),
            }
        }
        let child = Self::checked(
            openat(&self.file, name, DIRECTORY, Mode::empty())?.into(),
            self.path.join(name),
            self.uid,
        )?;
        if made {
            fchmod(&child.file, mode)?;
            child.file.sync_all()?;
            self.file.sync_all()?;
        }
        if private {
            child.require_private()?;
        }
        Ok(child)
    }

    pub fn require_private(&self) -> io::Result<()> {
        if self.file.metadata()?.mode() & 0o7777 != 0o700 {
            return Err(denied());
        }
        Ok(())
    }

    /// Pin a private working directory for a child process. Reserve a new
    /// descriptor before spawning, away from stdio and common shell redirections.
    /// CLOEXEC stays set in this process, even when other threads spawn children.
    pub fn duplicate_private_for_child(&self) -> io::Result<std::os::fd::OwnedFd> {
        self.verify()?;
        self.require_private()?;
        Ok(rustix::io::fcntl_dupfd_cloexec(&self.file, 10)?)
    }

    pub fn identity(&self) -> io::Result<(u64, u64)> {
        let meta = self.file.metadata()?;
        Ok((meta.dev(), meta.ino()))
    }

    /// Reopen with an independent file description, validating identity.
    pub fn reopen(&self) -> io::Result<Self> {
        let new = Self::open(&self.path, self.uid)?;
        let before = self.file.metadata()?;
        let after = new.file.metadata()?;
        if (before.ino(), before.dev()) != (after.ino(), after.dev()) {
            return Err(changed());
        }
        Ok(new)
    }

    pub fn verify(&self) -> io::Result<()> {
        self.reopen().map(|_| ())
    }

    pub fn lock(&self) -> io::Result<Lock<'_>> {
        self.file.try_lock().map_err(io::Error::from)?;
        Ok(Lock(self))
    }

    /// Inspect a public, root-relative policy input without opening it for
    /// content. NO_XDEV also rejects same-device bind mounts. Compare the
    /// returned stamp with a subsequent anchored read before using its bytes.
    pub fn public_stamp(&self, relative: &Path, gid: u32, limit: usize) -> io::Result<Stamp> {
        if relative.as_os_str().is_empty()
            || relative
                .components()
                .any(|c| !matches!(c, Component::Normal(_)))
            || relative.components().collect::<PathBuf>().as_os_str() != relative.as_os_str()
        {
            return Err(denied());
        }
        let file: File = openat2(
            &self.file,
            relative,
            OFlags::PATH | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
        )?
        .into();
        let meta = file.metadata()?;
        let stamp = Stamp::of(&meta, self.uid)?;
        if stamp.mode != 0o644 || stamp.gid != gid || meta.len() > limit as u64 {
            return Err(denied());
        }
        Ok(stamp)
    }

    /// Check for a free basename without opening a conflicting object for
    /// reading. O_PATH with O_NOFOLLOW also observes dangling symlinks and
    /// never invokes a device driver, waits on a FIFO or reads another file.
    /// This observation is advisory. Publication still uses RENAME_NOREPLACE.
    pub fn require_absent(&self, name: &OsStr) -> io::Result<()> {
        basename(name)?;
        let flags = OFlags::PATH | OFlags::CLOEXEC | OFlags::NOFOLLOW;
        match openat(&self.file, name, flags, Mode::empty()) {
            Err(Errno::NOENT) => Ok(()),
            Err(e) => Err(e.into()),
            Ok(_) => Err(changed()),
        }
    }

    pub fn read(&self, name: &OsStr, limit: usize) -> io::Result<Option<Snapshot>> {
        basename(name)?;
        let flags =
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY;
        let fd = match openat(&self.file, name, flags, Mode::empty()) {
            Ok(fd) => fd,
            Err(Errno::NOENT) => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        Snapshot::read(&fd.into(), self.uid, limit).map(Some)
    }
}

/// Unlock explicitly. A concurrent fork may retain the file description
/// until exec closes CLOEXEC descriptors.
#[must_use]
pub struct Lock<'a>(&'a Directory);

impl Drop for Lock<'_> {
    fn drop(&mut self) {
        let _ = self.0.file.unlock();
    }
}
