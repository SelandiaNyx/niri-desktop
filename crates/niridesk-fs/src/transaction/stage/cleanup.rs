//! Retire one private stage. Inventory once before the first destructive
//! operation. Claim names on the same pinned parent without replacement,
//! verify the displaced inode, and only then remove the known entry.
//! Never rediscover children after deletion starts or follow a symlink.

use super::{PrivateStage, changed, child, denied, scratch_name};
use rustix::fs::{AtFlags, Dir, RenameFlags, renameat_with, unlinkat};
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::os::unix::{ffi::OsStrExt, fs::MetadataExt};
use std::path::{Path, PathBuf};

#[cfg(test)]
mod tests;

// A build can leave many small files. Bound both aggregate inventory
// allocation and open ancestor descriptors instead of risking unbounded
// recursion over a tree supplied by an external process.
const BUDGET: usize = 64 * 1024 * 1024;
const DEPTH: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Identity {
    dev: u64,
    ino: u64,
    mode: u32,
    uid: u32,
    gid: u32,
    directory: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Image {
    id: Identity,
    length: u64,
    links: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl Image {
    pub(super) fn read(pin: &File) -> io::Result<Self> {
        let meta = pin.metadata()?;
        Ok(Self {
            id: Identity {
                dev: meta.dev(),
                ino: meta.ino(),
                mode: meta.mode(),
                uid: meta.uid(),
                gid: meta.gid(),
                directory: meta.is_dir(),
            },
            length: meta.len(),
            links: meta.nlink(),
            modified: (meta.mtime(), meta.mtime_nsec()),
            changed: (meta.ctime(), meta.ctime_nsec()),
        })
    }

    pub(super) fn published(file: &File, original: crate::transaction::Stamp) -> io::Result<Self> {
        let now = Self::read(file)?;
        let id = now.id;
        if (
            id.dev,
            id.ino,
            id.uid,
            id.gid,
            id.mode & 0o7777,
            now.modified,
            now.links,
        ) != (
            original.dev,
            original.ino,
            original.uid,
            original.gid,
            original.mode,
            original.mtime,
            1,
        ) {
            return Err(changed());
        }
        Ok(now)
    }

    // Each authorized child creation can change directory timestamps,
    // link count and size. Retain its identity, owner and exact mode,
    // and compare all metadata of the files themselves.
    pub(super) fn check_input(self, expected: Self) -> io::Result<()> {
        if self == expected || (self.id.directory && self.id == expected.id) {
            Ok(())
        } else {
            Err(changed())
        }
    }

    fn check(self, expected: Self) -> io::Result<()> {
        // Unlinking another hard link in this same inventory changes nlink
        // and ctime. Never relax the inode, type, ownership, length or mtime.
        if self == expected
            || (!self.id.directory
                && self.links < expected.links
                && self
                    == Self {
                        links: self.links,
                        changed: self.changed,
                        ..expected
                    })
        {
            return Ok(());
        }
        Err(changed())
    }
}

#[derive(PartialEq, Eq)]
pub(super) struct Entry {
    name: OsString,
    image: Image,
    contents: Vec<Entry>,
}

impl Entry {
    fn collect(
        folder: &File,
        name: &OsStr,
        image: Image,
        depth: usize,
        budget: &mut usize,
    ) -> io::Result<Self> {
        if depth > DEPTH {
            return Err(denied());
        }
        let mut contents = Vec::new();
        for entry in Dir::read_from(folder)? {
            let entry = entry?;
            let raw = entry.file_name().to_bytes();
            if matches!(raw, b"." | b"..") {
                continue;
            }
            *budget = budget
                .checked_sub(size_of::<Entry>() + raw.len())
                .ok_or_else(denied)?;
            let leaf = OsStr::from_bytes(raw);
            let pin = child(folder, leaf, false)?;
            let before = Image::read(&pin)?;
            if before.id.dev != image.id.dev
                || before.id.uid != image.id.uid
                || before.id.ino != entry.ino()
            {
                return Err(changed());
            }
            let next = if before.id.directory {
                let sub = child(folder, leaf, true)?;
                Image::read(&sub)?.check(before)?;
                Self::collect(&sub, leaf, before, depth + 1, budget)?
            } else {
                Self {
                    name: leaf.into(),
                    image: before,
                    contents: Vec::new(),
                }
            };
            contents.push(next);
        }
        Image::read(folder)?.check(image)?;
        contents.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        Ok(Self {
            name: name.into(),
            image,
            contents,
        })
    }

    // An unexpected file inserted during construction must not silently
    // become part of a read-only validation graph or the deletion plan.
    fn check_inputs(&self, base: &Path, expected: &BTreeMap<PathBuf, Image>) -> io::Result<usize> {
        let mut found = 0;
        for entry in &self.contents {
            let path = base.join(&entry.name);
            entry
                .image
                .check_input(*expected.get(&path).ok_or_else(changed)?)?;
            found += 1;
            if entry.image.id.directory {
                found += entry.check_inputs(&path, expected)?;
            }
        }
        Ok(found)
    }

    fn remove(&self, parent: &File) -> io::Result<()> {
        let pin = child(parent, &self.name, self.image.id.directory)?;
        Image::read(&pin)?.check(self.image)?;
        let claim = Claim::take(parent, self, pin)?;
        for sub in &self.contents {
            sub.remove(&claim.pin)?;
        }
        claim.remove()
    }
}

pub(super) fn inventory(stage: &PrivateStage) -> io::Result<Entry> {
    let folder = &stage.directory.file;
    let before = Image::read(folder)?;
    let mut budget = BUDGET;
    let plan = Entry::collect(folder, stage.name()?, before, 0, &mut budget)?;
    if let Some(expected) = &stage.authored
        && plan.check_inputs(Path::new(""), expected)? != expected.len()
    {
        return Err(changed());
    }
    Ok(plan)
}

pub(super) fn retire(stage: &PrivateStage) -> io::Result<()> {
    stage.verify_root()?;
    let dynamic;
    let plan = match &stage.sealed {
        Some(plan) => plan,
        None => {
            dynamic = inventory(stage)?;
            &dynamic
        }
    };
    stage.verify_root()?;
    plan.remove(&stage.parent.file)
}

// unlinkat cannot make deletion conditional on a specific inode. Move to an
// unpredictable, one-use name first. An old path reused after that point is
// never the target of a deletion, including on rollback.
struct Claim<'a> {
    parent: &'a File,
    original: &'a OsStr,
    private: String,
    pin: File,
    moved: Image,
    active: bool,
}

impl<'a> Claim<'a> {
    fn take(parent: &'a File, entry: &'a Entry, pin: File) -> io::Result<Self> {
        let private = scratch_name()?;
        renameat_with(
            parent,
            &entry.name,
            parent,
            private.as_str(),
            RenameFlags::NOREPLACE,
        )?;
        let mut claim = Self {
            parent,
            original: &entry.name,
            private,
            pin,
            moved: entry.image,
            active: true,
        };
        let moved = claim.current()?;
        // renameat2 changes ctime. An inode held open across the rename
        // cannot be recycled. The moved basename must still point to it.
        moved.check(Image {
            changed: moved.changed,
            ..entry.image
        })?;
        claim.moved = moved;
        Ok(claim)
    }

    fn current(&self) -> io::Result<Image> {
        let now = child(self.parent, OsStr::new(&self.private), false)?;
        let image = Image::read(&now)?;
        if image != Image::read(&self.pin)? {
            return Err(changed());
        }
        Ok(image)
    }

    fn remove(mut self) -> io::Result<()> {
        let current = self.current()?;
        let flags = if self.moved.id.directory {
            // Removing known children changes directory times and size.
            // AT_REMOVEDIR still refuses even a single new, unlisted child.
            if current.id != self.moved.id {
                return Err(changed());
            }
            AtFlags::REMOVEDIR
        } else {
            current.check(self.moved)?;
            AtFlags::empty()
        };
        unlinkat(self.parent, self.private.as_str(), flags)?;
        self.active = false;
        Ok(())
    }
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        if self.active {
            // A writer can also reclaim the original name while restoration
            // is pending. Leave the displaced entry private in that case.
            let _ = renameat_with(
                self.parent,
                self.private.as_str(),
                self.parent,
                self.original,
                RenameFlags::NOREPLACE,
            );
        }
    }
}
