//! Resolve only installed choices. The language list comes from glibc on
//! the real system. Console choices are names of public kbd resources, never
//! arbitrary input paths. No console device is opened even for validation.

use super::{Field, document::token};
use crate::{bounded_command, proof, services::fixed_identity};
use rustix::fs::{CWD, Dir, Mode, OFlags, ResolveFlags, openat2};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{File, Metadata},
    io::{self, ErrorKind},
    os::unix::fs::MetadataExt,
    path::Path,
    process::Command,
    time::Duration,
};

#[derive(Clone, Eq, PartialEq)]
pub(super) struct Inventory {
    pub names: Vec<String>,
    pub revision: String,
}

pub(super) fn normalized(name: &str) -> String {
    // Match systemd's display of glibc names without changing @modifiers,
    // territory case or any other encoding. E.g. ca_ES.utf8@valencia.
    if let Some((stem, suffix)) = name.split_once(".utf8")
        && (suffix.is_empty() || suffix.starts_with('@'))
    {
        return format!("{stem}.UTF-8{suffix}");
    }
    name.to_owned()
}

pub(super) fn languages(raw: &str, identity: &str) -> io::Result<Inventory> {
    let mut values = BTreeSet::new();
    for (i, name) in raw.lines().enumerate() {
        if i >= 4096 {
            return Err(ErrorKind::InvalidData.into());
        }
        let name = normalized(name);
        if token(&name) {
            values.insert(name);
        }
    }
    if !values.contains("C") {
        return Err(ErrorKind::InvalidData.into());
    }
    let names: Vec<_> = values.into_iter().collect();
    let revision = proof::content(identity, Some(&names.join("\n")));
    Ok(Inventory { names, revision })
}

pub(super) fn locales() -> io::Result<Inventory> {
    const TOOL: &str = "/usr/bin/locale";
    let identity =
        || fixed_identity(TOOL).map_err(|_| io::Error::from(ErrorKind::PermissionDenied));
    let before = identity()?;
    let mut cmd = Command::new(TOOL);
    cmd.env_clear()
        .current_dir("/")
        .env("LC_ALL", "C")
        .env("PATH", "/usr/bin:/bin")
        .arg("-a");
    let output = bounded_command::run(cmd, 256 * 1024, Duration::from_millis(1200))?;
    if !output.status.success() || output.diagnostics || before != identity()? {
        return Err(ErrorKind::InvalidData.into());
    }
    languages(&output.text, &before)
}

const READ: OFlags = OFlags::CLOEXEC
    .union(OFlags::DIRECTORY)
    .union(OFlags::NONBLOCK)
    .union(OFlags::RDONLY);
const UNDER: ResolveFlags = ResolveFlags::NO_SYMLINKS
    .union(ResolveFlags::NO_XDEV)
    .union(ResolveFlags::BENEATH);

struct Scan {
    uid: u32,
    gid: u32,
    field: Field,
    budget: usize,
    files: BTreeMap<String, Option<String>>,
}

fn denied() -> io::Error {
    ErrorKind::PermissionDenied.into()
}

fn basename(file: &str, field: Field) -> Option<&str> {
    let raw = file.strip_suffix(".gz").unwrap_or(file);
    let name = match field {
        Field::Language => return None,
        Field::Keymap => raw.strip_suffix(".map")?,
        // Exclude partial fonts, Unicode maps, text files and font sets.
        Field::Font => raw
            .strip_suffix(".psfu")
            .or_else(|| raw.strip_suffix(".psf"))?,
    };
    token(name).then_some(name)
}

impl Scan {
    fn safe(&self, meta: &Metadata) -> bool {
        meta.uid() == self.uid && meta.gid() == self.gid && meta.mode() & 0o6022 == 0
    }

    fn visit(&mut self, fd: &File, depth: usize) -> io::Result<()> {
        if depth > 8 || !self.safe(&fd.metadata()?) {
            return Err(denied());
        }
        let mut entries = Dir::read_from(fd)?;
        while let Some(entry) = entries.read() {
            self.budget = self.budget.checked_sub(1).ok_or_else(denied)?;
            let entry = entry?;
            let raw = entry.file_name();
            let Ok(leaf) = raw.to_str() else { continue };
            if leaf.starts_with('.') {
                continue;
            }
            // Use O_PATH first, so devices/FIFOs can never start a blocking
            // read. A symlink named like a real resource poisons that name.
            let path: File = openat2(
                fd,
                raw,
                OFlags::PATH | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                Mode::empty(),
                UNDER,
            )?
            .into();
            let meta = path.metadata()?;
            if self.field == Field::Keymap && meta.is_dir() {
                let dir: File = openat2(fd, raw, READ, Mode::empty(), UNDER)?.into();
                let child = dir.metadata()?;
                if (meta.dev(), meta.ino()) != (child.dev(), child.ino()) {
                    return Err(denied());
                }
                self.visit(&dir, depth + 1)?;
                continue;
            }
            let Some(name) = basename(leaf, self.field) else {
                continue;
            };
            let trusted = meta.is_file()
                && self.safe(&meta)
                && meta.nlink() == 1
                && meta.mode() & 0o004 != 0
                && (1..=4 * 1024 * 1024).contains(&meta.len());
            let stamp = trusted.then(|| {
                format!(
                    "{}:{}:{}:{}:{}:{}:{}:{}",
                    leaf,
                    meta.dev(),
                    meta.ino(),
                    meta.len(),
                    meta.mtime(),
                    meta.mtime_nsec(),
                    meta.ctime(),
                    meta.ctime_nsec()
                )
            });
            // A basename duplicated in e.g. two keyboard families cannot
            // identify the file that kbd will eventually select.
            self.files
                .entry(name.to_owned())
                .and_modify(|v| *v = None)
                .or_insert(stamp);
        }
        Ok(())
    }
}

pub(super) fn console(root: &Path, uid: u32, gid: u32, field: Field) -> io::Result<Inventory> {
    let (dir, tool) = match field {
        Field::Keymap => ("keymaps", "/usr/bin/loadkeys"),
        Field::Font => ("consolefonts", "/usr/bin/setfont"),
        Field::Language => return Err(denied()),
    };
    let identity = if root == Path::new("/") {
        fixed_identity(tool).map_err(|_| denied())?
    } else {
        // A synthetic tree may contain test data. Never execute its programs.
        String::from("isolated")
    };
    let mut scan = Scan {
        uid,
        gid,
        field,
        budget: 8192,
        files: BTreeMap::new(),
    };
    // /usr may have its own filesystem. Descend only after pinning it.
    let mut handle: File = openat2(
        CWD,
        root.join("usr"),
        READ,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?
    .into();
    for name in ["share", "kbd", dir] {
        if !scan.safe(&handle.metadata()?) {
            return Err(denied());
        }
        handle = openat2(&handle, name, READ, Mode::empty(), UNDER)?.into();
    }
    scan.visit(&handle, 0)?;
    let mut names = Vec::new();
    let mut parts = Vec::new();
    for (name, stamp) in scan.files {
        if let Some(stamp) = stamp {
            names.push(name);
            parts.push(stamp);
        }
    }
    if names.is_empty() {
        return Err(denied());
    }
    Ok(Inventory {
        names,
        revision: proof::content(&identity, Some(&parts.join("\n"))),
    })
}
