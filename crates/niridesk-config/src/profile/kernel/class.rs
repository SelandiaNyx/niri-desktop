//! Resolve only kernel platform-profile class links. Check the class
//! backlink and the physical parent before trusting even a numeric slot.
//! Open every node through the pinned sysfs mount with NO_XDEV and
//! NO_SYMLINKS. No link target is ever passed to an unrestricted open.

use super::{Class, Key, protocol};
use crate::sysfs::{DIR, DIRECT, Identity, Sysfs, bytes, denied, identity};
use rustix::fs::{Dir, Mode, OFlags, openat2, readlinkat};
use std::{
    ffi::OsStr,
    fs::File,
    io,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
};

const CLASS: &str = "class/platform-profile";
const LIMIT: usize = 16;

/// Includes all file identities, flags and the verified parent but no
/// text supplied by users. The selected value is committed separately.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Stamp {
    pub parent: Identity,
    pub dir: Identity,
    pub profile: Identity,
    name: Identity,
    choices: Identity,
    pub writable: bool,
}

#[derive(PartialEq, Eq)]
pub(super) struct Controller {
    pub key: Key,
    pub stamp: Stamp,
    pub name: String,
    pub current: Option<String>,
    pub choices: Option<Vec<String>>,
}

fn directory(kernel: &Sysfs, path: &Path, extra: OFlags) -> io::Result<File> {
    let dir = File::from(openat2(
        &kernel.sys,
        path,
        DIR | extra,
        Mode::empty(),
        DIRECT,
    )?);
    let meta = dir.metadata()?;
    if meta.uid() != kernel.uid || meta.gid() != kernel.gid || meta.mode() & 0o022 != 0 {
        return Err(denied());
    }
    Ok(dir)
}

// kernfs constructs relative links with zero or more '../' components
// followed by plain names. Resolve bytes only, never filesystem symlinks.
fn relative(origin: &Path, link: &[u8]) -> io::Result<PathBuf> {
    let mut target = origin.to_owned();
    let mut names = false;
    for part in link.split(|b| *b == b'/') {
        match part {
            b".." if !names && target.pop() => (),
            b".." | b"." | b"" => return Err(denied()),
            _ => {
                names = true;
                target.push(OsStr::from_bytes(part));
            }
        }
    }
    Ok(target)
}

impl<'a> Class<'a> {
    pub(super) fn open(kernel: &'a Sysfs) -> io::Result<Self> {
        Ok(Self {
            kernel,
            entries: directory(kernel, Path::new(CLASS), OFlags::RDONLY)?,
        })
    }

    pub(super) fn keys(&self) -> io::Result<(Vec<Key>, bool)> {
        let mut dir = Dir::read_from(&self.entries)?;
        let mut keys = Vec::new();
        let mut partial = false;
        for n in 0..=LIMIT + 2 {
            let Some(item) = dir.read() else { break };
            let item = item?;
            let bytes = item.file_name().to_bytes();
            if matches!(bytes, b"." | b"..") {
                continue;
            }
            if n == LIMIT + 2 || keys.len() == LIMIT {
                partial = true;
                break;
            }
            match std::str::from_utf8(bytes).ok().and_then(Key::new) {
                Some(key) if !keys.contains(&key) => keys.push(key),
                _ => partial = true,
            }
        }
        keys.sort_unstable();
        Ok((keys, partial))
    }

    pub(super) fn locate(&self, key: Key) -> io::Result<(File, Identity)> {
        let name = key.name();
        let link = readlinkat(&self.entries, name.as_str(), Vec::new())?;
        let target = relative(Path::new(CLASS), link.to_bytes())?;
        if !link.to_bytes().starts_with(b"../../devices/")
            || !(3..=32).contains(&target.components().count())
            || target.file_name() != Some(OsStr::new(&name))
        {
            return Err(denied());
        }
        let dir = directory(self.kernel, &target, OFlags::PATH)?;
        let subsystem = readlinkat(&dir, "subsystem", Vec::new())?;
        if relative(&target, subsystem.to_bytes())? != Path::new(CLASS) {
            return Err(denied());
        }
        // Non-class parents insert a platform-profile glue directory;
        // a class parent can be the immediate ancestor instead.
        let parent = target.parent().ok_or_else(denied)?;
        let expected = if parent.file_name() == Some(OsStr::new("platform-profile")) {
            parent.parent().ok_or_else(denied)?
        } else {
            parent
        };
        let link = readlinkat(&dir, "device", Vec::new())?;
        if expected == Path::new("devices") || relative(&target, link.to_bytes())? != expected {
            return Err(denied());
        }
        let parent = directory(self.kernel, expected, OFlags::PATH)?;
        Ok((dir, identity(&parent)?))
    }

    pub(super) fn controller(&self, key: Key) -> io::Result<Controller> {
        let (dir, parent) = self.locate(key)?;
        let name = self.kernel.node(&dir, "name", false)?;
        let choices = self.kernel.node(&dir, "choices", false)?;
        let profile = self.kernel.node(&dir, "profile", false)?;
        let stamp = Stamp {
            parent,
            dir: identity(&dir)?,
            profile: identity(&profile)?,
            name: identity(&name)?,
            choices: identity(&choices)?,
            writable: self.kernel.writable && profile.metadata()?.mode() & 0o7777 == 0o644,
        };
        let name = bytes(&name)?;
        if name.trim().is_empty()
            || name.len() > 96
            || !name.bytes().all(|b| b.is_ascii_graphic() || b == b' ')
        {
            return Err(denied());
        }
        let choices = bytes(&choices).ok().and_then(|s| protocol::choices(&s));
        let current = bytes(&profile).ok().filter(|s| protocol::token(s));
        Ok(Controller {
            key,
            stamp,
            name,
            choices,
            current,
        })
    }
}
