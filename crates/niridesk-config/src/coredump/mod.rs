//! Fixed scope for Studio and niridesk-admin. Only the caller's verified
//! external systemd core files are eligible. A token identifies exactly one
//! reviewed inode. No path arguments, journal access, shell, or bulk operation.
//! This module never reads a byte of the process memory image.

mod identity;
mod remove;
#[cfg(test)]
mod tests;

use std::fs::File;
use std::io::{self, ErrorKind};
use std::os::unix::fs::MetadataExt;

use crate::proof;
use identity::{Stamp, identify, parse, stamp};
use rustix::fs::{self, Dir, Mode, OFlags, openat};
use rustix::process::{geteuid, getuid};

const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::CLOEXEC)
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK);
const MAX_FILES: usize = 4096;
const DISPLAY_LIMIT: usize = 200;

fn denied() -> io::Error {
    ErrorKind::PermissionDenied.into()
}
fn changed() -> io::Error {
    ErrorKind::AlreadyExists.into()
}

/// Kept opaque to prevent a caller overwriting the label while preserving a
/// different item's deletion proof. No serde or Debug for crash information.
#[derive(Clone, Eq, PartialEq)]
pub struct Entry {
    comm: String,
    boot: String,
    pid: u32,
    uid: u32,
    signal: u8,
    timestamp_us: u64,
    size_bytes: u64,
    filename: String,
    version: String,
}

impl Entry {
    pub fn comm(&self) -> &str {
        &self.comm
    }
    pub fn boot(&self) -> &str {
        &self.boot
    }
    pub fn pid(&self) -> u32 {
        self.pid
    }
    pub fn uid(&self) -> u32 {
        self.uid
    }
    pub fn signal(&self) -> u8 {
        self.signal
    }
    pub fn timestamp_us(&self) -> u64 {
        self.timestamp_us
    }
    pub fn size_bytes(&self) -> u64 {
        self.size_bytes
    }
    pub fn compression(&self) -> Option<&'static str> {
        [".zst", ".lz4", ".xz"]
            .into_iter()
            .find(|ext| self.filename.ends_with(ext))
    }
    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn verify(&self) -> io::Result<()> {
        if current()?.locate(&self.version)?.entry != *self {
            return Err(changed());
        }
        Ok(())
    }

    pub fn verify_removed(&self) -> io::Result<()> {
        let store = current()?;
        if self.uid != store.actor {
            return Err(denied());
        }
        remove::absent(&store.dir, &self.filename)
    }
}

#[derive(Clone, Default)]
pub struct Inventory {
    pub entries: Vec<Entry>,
    pub total_bytes: u64,
    pub total_count: usize,
    /// A record for this actor was unreadable or lacked supporting evidence.
    pub limited: bool,
}

struct Store {
    dir: File,
    owner: u32,
    actor: u32,
}

struct Opened {
    entry: Entry,
    file: File,
    stamp: Stamp,
}

fn check_dir(dir: &File, owner: u32) -> io::Result<(u64, u64)> {
    let m = dir.metadata()?;
    if !m.is_dir() || m.uid() != owner || m.mode() & 0o022 != 0 {
        return Err(denied());
    }
    Ok((m.dev(), m.ino()))
}

fn open_store(actor: u32) -> io::Result<Store> {
    if actor == 0 || actor == u32::MAX {
        return Err(denied());
    }
    let mut dir = File::from(fs::open("/", DIRECTORY, Mode::empty())?);
    check_dir(&dir, 0)?;
    for part in ["var", "lib", "systemd", "coredump"] {
        dir = openat(&dir, part, DIRECTORY, Mode::empty())?.into();
        check_dir(&dir, 0)?;
    }
    Ok(Store {
        dir,
        owner: 0,
        actor,
    })
}

fn current() -> io::Result<Store> {
    if getuid() != geteuid() {
        return Err(denied());
    }
    open_store(getuid().as_raw())
}

impl Store {
    fn inspect(&self, filename: &str) -> io::Result<Opened> {
        let parsed = parse(filename).ok_or_else(denied)?;
        if self.actor != parsed.uid || self.actor == 0 {
            return Err(denied());
        }
        let parent = check_dir(&self.dir, self.owner)?;
        // Filter links, FIFOs and devices before opening. No followed links or
        // blocking opens even if another collector moves the name meanwhile.
        let handle = File::from(openat(
            &self.dir,
            filename,
            OFlags::PATH | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        )?);
        let s = stamp(&handle.metadata()?, self.owner)?;
        let file = File::from(openat(
            &self.dir,
            filename,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY,
            Mode::empty(),
        )?);
        let entry = identify(&file, filename, &parsed, parent, self.owner, &s)?;
        Ok(Opened {
            entry,
            file,
            stamp: s,
        })
    }

    fn visit(
        &self,
        mut visitor: impl FnMut(io::Result<Opened>) -> io::Result<()>,
    ) -> io::Result<()> {
        check_dir(&self.dir, self.owner)?;
        for (i, item) in Dir::read_from(&self.dir)?.enumerate() {
            if i >= MAX_FILES {
                return Err(ErrorKind::FileTooLarge.into());
            }
            let item = item?;
            let Ok(name) = item.file_name().to_str() else {
                continue;
            };
            // Never open another user's files, even in the privileged process.
            if parse(name).is_some_and(|id| id.uid == self.actor) {
                visitor(self.inspect(name))?;
            }
        }
        Ok(())
    }

    fn list(&self) -> io::Result<Inventory> {
        let mut inv = Inventory::default();
        self.visit(|item| {
            match item {
                Ok(opened) => {
                    inv.total_bytes = inv.total_bytes.saturating_add(opened.entry.size_bytes);
                    inv.entries.push(opened.entry);
                }
                Err(_) => inv.limited = true,
            }
            Ok(())
        })?;
        inv.entries.sort_by(|a, b| {
            b.timestamp_us
                .cmp(&a.timestamp_us)
                .then_with(|| a.filename.cmp(&b.filename))
        });
        inv.total_count = inv.entries.len();
        inv.entries.truncate(DISPLAY_LIMIT);
        Ok(inv)
    }

    fn locate(&self, version: &str) -> io::Result<Opened> {
        if !proof::is_token(version) {
            return Err(denied());
        }
        let mut found = None;
        self.visit(|item| {
            if let Ok(opened) = item
                && opened.entry.version == version
                && found.replace(opened).is_some()
            {
                return Err(changed());
            }
            Ok(())
        })?;
        found.ok_or_else(changed)
    }
}

pub fn scan() -> io::Result<Inventory> {
    current()?.list()
}

/// Polkit's caller UID is supplied by the administrator entry point. Exactly
/// one current external file can be selected, without accepting any path.
pub fn remove_for_caller(actor: u32, token: &str) -> io::Result<()> {
    if !getuid().is_root() || !geteuid().is_root() || !proof::is_token(token) {
        return Err(denied());
    }
    let store = open_store(actor)?;
    let candidate = store.locate(token)?;
    store.remove(candidate, || {
        let now = open_store(actor)?;
        if check_dir(&now.dir, 0)? != check_dir(&store.dir, 0)? {
            return Err(changed());
        }
        Ok(())
    })
}
