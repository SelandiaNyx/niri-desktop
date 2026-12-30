//! Local-only capture. Enumerate through a pinned descriptor, compare it
//! against the directory trusted by the transaction primitive, and never
//! descend into links. An invalid active graph may still be backed up.

use super::manager::{FILES, LIMIT, NiriSnapshotManager, TOTAL, changed, invalid};
use crate::{
    fs_safe::{
        effective_uid,
        transaction::{Directory, Snapshot},
    },
    niri::includes,
};
use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    io::{self, ErrorKind},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

use rustix::fs::{AtFlags, CWD, Dir, FileType, Mode, OFlags, ResolveFlags, fstat, openat2, statat};

/// Obtain child names without traversing a replaced ancestor. All actual
/// reads below use Directory::child/read, never the enumerated path string.
pub(super) fn entries(
    path: &Path,
    dir: &Directory,
    budget: &mut usize,
) -> io::Result<Vec<(OsString, FileType, usize)>> {
    let pin = openat2(
        CWD,
        path,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY | OFlags::NONBLOCK,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?;
    let meta = fstat(&pin)?;
    if dir.identity()? != (meta.st_dev, meta.st_ino) {
        return Err(changed());
    }
    let mut names = Vec::new();
    for child in Dir::read_from(&pin)? {
        let child = child?;
        let name = OsStr::from_bytes(child.file_name().to_bytes());
        if name == "." || name == ".." {
            continue;
        }
        *budget = budget.checked_sub(1).ok_or(ErrorKind::FileTooLarge)?;
        let stat = statat(
            &pin,
            name,
            AtFlags::SYMLINK_NOFOLLOW | AtFlags::NO_AUTOMOUNT,
        )?;
        let ty = FileType::from_raw_mode(stat.st_mode);
        // No mounted descendants, including same-device bind aliases.
        if matches!(ty, FileType::Directory | FileType::RegularFile) {
            let sub = openat2(
                &pin,
                name,
                OFlags::PATH | OFlags::CLOEXEC,
                Mode::empty(),
                ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
            )?;
            let actual = fstat(&sub)?;
            if (actual.st_dev, actual.st_ino) != (stat.st_dev, stat.st_ino) {
                return Err(changed());
            }
        }
        names.push((
            name.to_owned(),
            ty,
            usize::try_from(stat.st_size).unwrap_or(usize::MAX),
        ));
    }
    dir.verify()?;
    Ok(names)
}

#[derive(PartialEq, Eq)]
pub(super) struct Capture {
    pub scope: String,
    pub files: BTreeMap<String, Snapshot>,
    pub links: usize,
    parents: BTreeMap<PathBuf, (u64, u64)>,
}

struct Scan {
    result: Capture,
    entries: usize,
    bytes: usize,
}

impl Capture {
    pub fn live(manager: &NiriSnapshotManager) -> io::Result<Self> {
        let (root, scope) = manager.installation()?;
        let copy = Self::read(&root, scope)?;
        if manager.installation()? != (root, copy.scope.clone()) {
            return Err(changed());
        }
        Ok(copy)
    }

    pub fn read(root: &Path, scope: String) -> io::Result<Self> {
        let dir = Directory::open(root, effective_uid())?;
        let mut scan = Scan {
            result: Self {
                scope,
                files: BTreeMap::new(),
                links: 0,
                parents: BTreeMap::new(),
            },
            entries: 16384,
            bytes: TOTAL,
        };
        scan.visit(root, &dir, Path::new(""))?;
        if !scan.result.files.contains_key("config.kdl") {
            return Err(invalid());
        }
        Ok(scan.result)
    }

    pub fn verify(&self, manager: &NiriSnapshotManager) -> io::Result<()> {
        if Self::live(manager)? != *self {
            return Err(changed());
        }
        Ok(())
    }
}

impl Scan {
    fn visit(&mut self, path: &Path, dir: &Directory, rel: &Path) -> io::Result<()> {
        if rel.components().count() >= 12 || self.result.parents.len() >= 1024 {
            return Err(invalid());
        }
        let id = dir.identity()?;
        if self.result.parents.values().any(|&held| held == id) {
            return Err(invalid());
        }
        self.result.parents.insert(rel.to_owned(), id);
        for (name, kind, _) in entries(path, dir, &mut self.entries)? {
            let next = rel.join(&name);
            if kind == FileType::Symlink {
                self.result.links += 1;
            } else if kind == FileType::Directory && name != ".git" {
                self.visit(&path.join(&name), &dir.child(&name, false, false)?, &next)?;
            } else if next.extension() == Some(OsStr::new("kdl")) {
                if kind != FileType::RegularFile || self.result.files.len() >= FILES {
                    return Err(invalid());
                }
                let key = next.to_str().ok_or_else(invalid)?;
                includes::relative(key)?;
                let image = dir.read(&name, LIMIT)?.ok_or_else(changed)?;
                self.bytes = self
                    .bytes
                    .checked_sub(image.data.len())
                    .ok_or(ErrorKind::FileTooLarge)?;
                std::str::from_utf8(&image.data).map_err(|_| invalid())?;
                self.result.files.insert(key.to_owned(), image);
            }
        }
        dir.verify()
    }
}
