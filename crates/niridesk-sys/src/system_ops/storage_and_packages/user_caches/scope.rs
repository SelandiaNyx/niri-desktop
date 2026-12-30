//! Open the selected XDG tree once and descend by descriptor. All children
//! must be on the same mount, even when a bind mount shares the device number.
//! O_PATH reads identity only. File content is never read from Trash/files.

use rustix::fs::{AtFlags, CWD, Dir, Mode, OFlags, ResolveFlags, StatxFlags, openat2, statx};
use std::ffi::{OsStr, OsString};
use std::fs::{File, Metadata};
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path};

use super::{CleanupIssue as Issue, SafeCacheTarget as Target};

const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC)
    .union(OFlags::NONBLOCK)
    .union(OFlags::NOFOLLOW);
const DIRECT: ResolveFlags = ResolveFlags::NO_SYMLINKS
    .union(ResolveFlags::BENEATH)
    .union(ResolveFlags::NO_XDEV);

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct Stamp {
    id: (u64, u64, u64),
    uid: u32,
    gid: u32,
    mode: u32,
    links: u64,
    pub length: u64,
    pub directory: bool,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl Stamp {
    pub fn read(file: &File) -> io::Result<Self> {
        let meta = file.metadata()?;
        let entry = statx(
            file,
            "",
            AtFlags::EMPTY_PATH | AtFlags::NO_AUTOMOUNT,
            StatxFlags::MNT_ID,
        )?;
        if entry.stx_mask & StatxFlags::MNT_ID.bits() == 0 {
            return Err(io::ErrorKind::Unsupported.into());
        }
        Self::from_meta(&meta, entry.stx_mnt_id)
    }

    fn from_meta(meta: &Metadata, mount: u64) -> io::Result<Self> {
        // Hard linked payloads can be in use elsewhere. Never count them as
        // recoverable space. Do not use a writable shared tree for staging.
        if meta.uid() != crate::fs_safe::effective_uid()
            || !(meta.is_dir() || meta.is_file() && meta.nlink() == 1)
            || meta.is_dir() && meta.mode() & 0o022 != 0
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(Self {
            id: (mount, meta.dev(), meta.ino()),
            uid: meta.uid(),
            gid: meta.gid(),
            mode: meta.mode(),
            links: meta.nlink(),
            length: meta.len(),
            directory: meta.is_dir(),
            modified: (meta.mtime(), meta.mtime_nsec()),
            changed: (meta.ctime(), meta.ctime_nsec()),
        })
    }

    // Renaming changes ctime. The *pre*-rename check always compares all
    // fields. Never relax it merely because the file still has the same size.
    pub fn after_move(&self, prior: &Self) -> bool {
        self == &Self {
            changed: self.changed,
            ..*prior
        }
    }

    // A parent directory's size, times and link count will change as approved
    // children are removed. Retain its mount, inode and access checks.
    pub fn same_dir(&self, prior: &Self) -> bool {
        self.directory
            && prior.directory
            && self.id == prior.id
            && self.mode == prior.mode
            && self.uid == prior.uid
            && self.gid == prior.gid
    }
}

pub(super) fn root(base: &Path, target: Target) -> io::Result<File> {
    if !base.is_absolute()
        || base.parent().is_none()
        || base.components().any(|c| c == Component::ParentDir)
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    // The XDG directory itself can reside on a different filesystem from HOME.
    let parent = File::from(openat2(
        CWD,
        base,
        DIRECTORY,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?);
    Stamp::read(&parent)?;
    folder(
        &parent,
        OsStr::new(match target {
            Target::Trash => "Trash",
            Target::Thumbnails => "thumbnails",
        }),
    )
}

fn child(parent: &File, name: &OsStr, flags: OFlags) -> io::Result<File> {
    if Path::new(name).file_name() != Some(name) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(openat2(parent, name, flags, Mode::empty(), DIRECT)?.into())
}

pub(super) fn folder(parent: &File, name: &OsStr) -> io::Result<File> {
    let dir = child(parent, name, DIRECTORY)?;
    Stamp::read(&dir)?;
    Ok(dir)
}

pub(super) fn pin(parent: &File, name: &OsStr) -> io::Result<(File, Stamp)> {
    let pin = child(parent, name, OFlags::PATH | OFlags::CLOEXEC)?;
    let stamp = Stamp::read(&pin)?;
    Ok((pin, stamp))
}

/// Read a fixed-size thumbnail prefix or the small Trash description. The
/// latter is validated only for format. Never resolve or return the old path.
pub(super) fn prefix(pin: &File, stamp: Stamp, limit: usize) -> io::Result<Vec<u8>> {
    if stamp.directory || limit > 16 * 1024 || Stamp::read(pin)? != stamp {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    // A second open by basename could activate a device swapped in between
    // stat and read. Reopen only our pinned regular file through procfs. A
    // missing procfs or a changed identity makes this pair ineligible.
    let path = format!("/proc/self/fd/{}", pin.as_raw_fd());
    let file = File::from(rustix::fs::open(
        path.as_str(),
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY,
        Mode::empty(),
    )?);
    if Stamp::read(&file)? != stamp {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = Vec::with_capacity(limit);
    (&file).take(limit as u64).read_to_end(&mut bytes)?;
    if Stamp::read(&file)? != stamp || bytes.len() != limit {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(bytes)
}

#[derive(Default)]
pub(super) struct Budget {
    entries: usize,
    bytes: usize,
    description_bytes: usize,
}

impl Budget {
    pub fn names(&mut self, folder: &File) -> Result<Vec<OsString>, Issue> {
        let before = Stamp::read(folder)?;
        let mut names = Vec::new();
        for entry in Dir::read_from(folder).map_err(io::Error::from)? {
            let entry = entry.map_err(io::Error::from)?;
            let name = OsStr::from_bytes(entry.file_name().to_bytes());
            if matches!(name.as_bytes(), b"." | b"..") {
                continue;
            }
            self.entries += 1;
            self.bytes = self.bytes.saturating_add(name.len());
            if self.entries > 100_000 || self.bytes > 8 * 1024 * 1024 {
                return Err(Issue::Limit);
            }
            names.push(name.to_owned());
        }
        if Stamp::read(folder)? != before {
            return Err(Issue::Changed);
        }
        names.sort_unstable();
        if names.windows(2).any(|p| p[0] == p[1]) {
            return Err(Issue::Changed);
        }
        Ok(names)
    }

    pub fn account_info(&mut self, bytes: usize) -> Result<(), Issue> {
        self.description_bytes = self.description_bytes.saturating_add(bytes);
        if self.description_bytes > 8 * 1024 * 1024 {
            return Err(Issue::Limit);
        }
        Ok(())
    }
}
