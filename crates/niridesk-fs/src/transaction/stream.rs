//! Stage a large user output without exposing a partial public file. All
//! mutations are relative to a pinned, user-owned parent. A late creator
//! always wins. The producer must finish and validate its format before
//! calling publish. No backup, removal or replacement of live names here.

use std::ffi::{OsStr, OsString};
use std::fs::{File, Metadata};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path};

use rustix::fs::{
    AtFlags, CWD, Mode, OFlags, ResolveFlags, fchmod, linkat, mkdirat, openat, openat2, statat,
};
use rustix::io::Errno;

use super::{DIRECTORY, Directory, PrivateStage, Stamp, basename, changed, denied};

#[cfg(test)]
mod tests;

const DATA: &str = "unfinished";
const PROBE: &str = "probe";
const DIRECT: ResolveFlags = ResolveFlags::BENEATH
    .union(ResolveFlags::NO_SYMLINKS)
    .union(ResolveFlags::NO_XDEV);

/// Receipt from a successful publish. Include both timestamps so a later
/// edit or a byte-identical replacement cannot be reported as our output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamIdentity {
    pub stamp: Stamp,
    pub length: u64,
}

impl StreamIdentity {
    fn from_meta(meta: &Metadata, uid: u32) -> io::Result<Self> {
        let stamp = Stamp::of(meta, uid)?;
        if stamp.mode != 0o600 || meta.len() == 0 {
            return Err(denied());
        }
        Ok(Self {
            stamp,
            length: meta.len(),
        })
    }

    /// Inspect a single finished file without opening a replacement device,
    /// following a symlink or granting read access through a bind mount.
    pub fn inspect(path: &Path) -> io::Result<Self> {
        let (parent, name) = split(path)?;
        let dir = Directory::open(parent, crate::effective_uid())?;
        Self::at(&dir, name)
    }

    fn at(parent: &Directory, name: &OsStr) -> io::Result<Self> {
        let file: File = openat2(
            &parent.file,
            name,
            OFlags::PATH | OFlags::CLOEXEC,
            Mode::empty(),
            DIRECT,
        )?
        .into();
        let info = Self::from_meta(&file.metadata()?, parent.uid)?;
        parent.verify()?;
        Ok(info)
    }
}

fn split(path: &Path) -> io::Result<(&Path, &OsStr)> {
    if !path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
        return Err(denied());
    }
    let name = path.file_name().ok_or_else(denied)?;
    basename(name)?;
    let parent = path.parent().ok_or_else(denied)?;
    if parent.join(name).as_os_str() != path.as_os_str() {
        return Err(denied());
    }
    Ok((parent, name))
}

impl Directory {
    /// Find a safe ancestor before creating missing output directories. An
    /// existing directory is never chmod'ed, even if it appeared during mkdir.
    pub fn output_parent(path: &Path) -> io::Result<Self> {
        let uid = crate::effective_uid();
        let mut missing = Vec::new();
        let mut current = path;
        let mut dir = loop {
            match Self::open(current, uid) {
                Ok(dir) => break dir,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    missing.push(current.file_name().ok_or_else(denied)?);
                    current = current.parent().ok_or_else(denied)?;
                }
                Err(error) => return Err(error),
            }
        };
        for name in missing.into_iter().rev() {
            dir.verify()?;
            match mkdirat(&dir.file, name, Mode::from_raw_mode(0o700)) {
                Ok(()) => dir.file.sync_all()?,
                Err(Errno::EXIST) => {}
                Err(error) => return Err(error.into()),
            }
            let fd = openat2(&dir.file, name, DIRECTORY, Mode::empty(), DIRECT)?;
            dir = Self::checked(fd.into(), dir.path.join(name), uid)?;
            dir.require_private()?;
        }
        dir.verify()?;
        Ok(dir)
    }
}

/// The only visible-name operation is a no-replace hard link from a held
/// descriptor. Neither a delayed writer nor a moved parent grants permission
/// to remove someone else's file. Dropping an unpublished anonymous file
/// also handles interrupted encodes and abrupt process exit.
pub struct PendingStream {
    parent: Directory,
    name: OsString,
    file: File,
    fallback: Option<PrivateStage>,
}

impl PendingStream {
    pub fn create(path: &Path) -> io::Result<Self> {
        Self::prepare(path, None, false)
    }

    /// A supervisor pinned an existing directory before spawning its worker.
    /// Never recreate a disappeared path or accept a reassigned directory.
    pub fn create_reviewed(path: &Path, expected: (u64, u64)) -> io::Result<Self> {
        Self::prepare(path, Some(expected), false)
    }

    fn prepare(path: &Path, expected: Option<(u64, u64)>, named: bool) -> io::Result<Self> {
        let (path, name) = split(path)?;
        let parent = if let Some(identity) = expected {
            let dir = Directory::open(path, crate::effective_uid())?;
            if dir.identity()? != identity {
                return Err(changed());
            }
            dir
        } else {
            Directory::output_parent(path)?
        };
        match statat(&parent.file, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(_) => return Err(io::ErrorKind::AlreadyExists.into()),
            Err(Errno::NOENT) => {}
            Err(err) => return Err(err.into()),
        }
        let result = if named {
            Err(Errno::OPNOTSUPP)
        } else {
            openat(
                &parent.file,
                ".",
                OFlags::TMPFILE | OFlags::RDWR | OFlags::CLOEXEC,
                Mode::from_raw_mode(0o600),
            )
        };
        let (file, fallback) = match result {
            Ok(fd) => (File::from(fd), None),
            // Fallback only on explicit lack of filesystem support. A denial
            // or I/O failure must never trigger a less restrictive attempt.
            Err(Errno::OPNOTSUPP | Errno::ISDIR | Errno::NOENT) => {
                parent.require_private()?;
                check_link_support(&parent)?;
                let (stage, file) = named_file(&parent)?;
                (file, Some(stage))
            }
            Err(err) => return Err(err.into()),
        };
        let output = Self {
            parent,
            name: name.into(),
            file,
            fallback,
        };
        fchmod(&output.file, Mode::from_raw_mode(0o600))?;
        output.file.try_lock().map_err(io::Error::from)?;
        output.verify()?;
        Ok(output)
    }

    /// Hand a clone of this descriptor to one streaming producer. Never
    /// provide the final destination as a command argument.
    pub fn file(&self) -> &File {
        &self.file
    }

    pub fn verify(&self) -> io::Result<()> {
        self.parent.verify()?;
        let meta = self.file.metadata()?;
        if !meta.is_file()
            || meta.mode() & 0o7777 != 0o600
            || meta.uid() != self.parent.uid
            || meta.nlink() != u64::from(self.fallback.is_some())
            || meta.dev() != self.parent.identity()?.0
        {
            return Err(denied());
        }
        if let Some(stage) = &self.fallback {
            stage.verify()?;
            let visible = statat(&stage.directory().file, DATA, AtFlags::SYMLINK_NOFOLLOW)?;
            if (visible.st_dev, visible.st_ino) != (meta.dev(), meta.ino()) {
                return Err(changed());
            }
        }
        Ok(())
    }

    /// No rollback by pathname after the link. If a late sync or identity
    /// check fails, preserve the complete file and report the uncertainty.
    pub fn publish(mut self, length: u64) -> io::Result<StreamIdentity> {
        if length == 0 || self.file.metadata()?.len() != length {
            return Err(changed());
        }
        self.file.sync_all()?;
        self.verify()?;
        link_pin(&self.file, &self.parent, &self.name)?;
        self.retire_stage()?;
        self.file.sync_all()?;
        self.parent.file.sync_all()?;
        let expected = StreamIdentity::from_meta(&self.file.metadata()?, self.parent.uid)?;
        if expected.length != length || StreamIdentity::at(&self.parent, &self.name)? != expected {
            return Err(changed());
        }
        Ok(expected)
    }

    fn retire_stage(&mut self) -> io::Result<()> {
        if let Some(mut stage) = self.fallback.take() {
            stage.seal_stream(&self.file, &[OsStr::new(DATA)])?;
            drop(stage);
        }
        Ok(())
    }
}

impl Drop for PendingStream {
    fn drop(&mut self) {
        let _ = self.retire_stage();
    }
}

// AT_EMPTY_PATH would require capabilities. Following our own live descriptor
// is unprivileged, targets the exact inode, and never follows a destination.
fn link_pin(file: &File, parent: &Directory, name: &OsStr) -> io::Result<()> {
    linkat(
        CWD,
        format!("/proc/self/fd/{}", file.as_raw_fd()),
        &parent.file,
        name,
        AtFlags::SYMLINK_FOLLOW,
    )?;
    Ok(())
}

// Some filesystems have no O_TMPFILE. Permit a random 0700 sibling only
// under an already private parent with proven hard-link support. A crash can
// leave that private work directory. Never scavenge it by name on startup.
fn named_file(parent: &Directory) -> io::Result<(PrivateStage, File)> {
    let mut stage = parent.reopen()?.private_stage(".niridesk-stream")?;
    stage.require_empty_on_drop();
    let file = openat(
        &stage.directory().file,
        DATA,
        OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o600),
    )?;
    Ok((stage, file.into()))
}

fn check_link_support(parent: &Directory) -> io::Result<()> {
    let (mut stage, file) = named_file(parent)?;
    let link = link_pin(&file, stage.directory(), OsStr::new(PROBE));
    let names = [OsStr::new(DATA), OsStr::new(PROBE)];
    stage.seal_stream(&file, &names[..if link.is_ok() { 2 } else { 1 }])?;
    drop(stage);
    link?;
    if file.metadata()?.nlink() != 0 {
        return Err(denied());
    }
    Ok(())
}
