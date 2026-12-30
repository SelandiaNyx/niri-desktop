//! Pinned, local systemd timer provenance shared by Studio and niridesk-admin.
//! An empty OnCalendar= resets *all* existing triggers, including monotonic
//! ones. Accept only the normal hourly base, known Snapper ordering fragment
//! and our own exact file. An override, mask or ambiguous peer disables writes.

use super::{LIMIT, PATH, inspect};
use crate::{
    SystemTarget, proof,
    unit_paths::{SEARCH_DIRS, VENDOR_DIR, checked_dir},
};
use niridesk_fs::transaction::{Directory, Snapshot};
use rustix::fs::{CWD, Dir, FileType, Mode, OFlags, ResolveFlags, openat2, readlinkat_raw};
use std::{
    ffi::OsStr,
    fs::File,
    io::{self, ErrorKind},
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::Path,
};

const ETC_DIR: &str = "etc/systemd/system";
const TIMER: &str = "snapper-timeline.timer";
const SERVICE: &str = "snapper-timeline.service";
const DROPS: &str = "snapper-timeline.timer.d";
const ORDERING: &str = "10-snapper-sync-override.conf";
const UNIT_LIMIT: usize = 32 * 1024;

fn changed() -> io::Error {
    ErrorKind::AlreadyExists.into()
}
fn unsupported() -> io::Error {
    ErrorKind::InvalidData.into()
}

fn optional<T>(value: io::Result<T>) -> io::Result<Option<T>> {
    match value {
        Ok(t) => Ok(Some(t)),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

// Check regularity, mode and hard-link count with O_PATH before opening
// anything for IO. A directory or a device cannot become a policy source.
fn public(
    base: &Directory,
    parent: &Directory,
    path: &Path,
    gid: u32,
    limit: usize,
) -> io::Result<Snapshot> {
    let stamp = base.public_stamp(path, gid, limit)?;
    let name = path.file_name().ok_or_else(unsupported)?;
    let image = parent.read(name, limit)?.ok_or_else(changed)?;
    if image.stamp != stamp || base.public_stamp(path, gid, limit)? != stamp {
        return Err(changed());
    }
    parent.verify()?;
    base.verify()?;
    Ok(image)
}

fn text(file: &Snapshot) -> io::Result<&str> {
    std::str::from_utf8(&file.data).map_err(|_| unsupported())
}

pub fn read_public(etc: &Directory, gid: u32) -> io::Result<Option<Snapshot>> {
    let dir =
        etc.child("systemd".as_ref(), false, false)?
            .child("system".as_ref(), false, false)?;
    let Some(parent) = optional(dir.child(DROPS.as_ref(), false, false))? else {
        return Ok(None);
    };
    let relative = Path::new(PATH)
        .strip_prefix("/etc")
        .map_err(|_| unsupported())?;
    let Some(image) = optional(public(etc, &parent, relative, gid, LIMIT))? else {
        return Ok(None);
    };
    inspect(Some(text(&image)?)).ok_or_else(unsupported)?;
    Ok(Some(image))
}

// Only a packaged timeline timer with the native hourly trigger is a safe
// origin for a reset. Never convert an inherited policy into a new default.
fn compatible(input: &str, unit: &str) -> bool {
    if input.contains(['\\', '\r', '\0']) {
        return false;
    }
    let mut section = "";
    let mut found = false;
    for line in input.lines().map(str::trim) {
        if line.is_empty() || line.starts_with(['#', ';']) {
            continue;
        }
        if line.starts_with('[') {
            match (unit, line) {
                (_, "[Unit]") | (TIMER, "[Timer]" | "[Install]") | (SERVICE, "[Service]") => {
                    section = line
                }
                _ => return false,
            }
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return false;
        };
        match (section, key, value) {
            ("[Unit]", "Description" | "Documentation", _) => {}
            ("[Unit]", "After" | "Requires", _) if unit == SERVICE => {}
            ("[Install]", "WantedBy", "timers.target") => {}
            ("[Timer]", "Unit", SERVICE) => {}
            ("[Timer]", "OnCalendar", "hourly" | "*-*-* *:00:00") if !found => found = true,
            ("[Service]", "Type", "simple" | "oneshot") => {}
            (
                "[Service]",
                "ExecStart",
                "/usr/lib/snapper/systemd-helper --timeline"
                | "/usr/libexec/snapper/systemd-helper --timeline",
            ) if !found => found = true,
            (
                "[Service]",
                "CapabilityBoundingSet"
                | "LockPersonality"
                | "NoNewPrivileges"
                | "PrivateNetwork"
                | "ProtectHostname"
                | "RestrictAddressFamilies"
                | "RestrictRealtime"
                | "ProtectSystem"
                | "ProtectHome"
                | "ProtectClock"
                | "PrivateTmp"
                | "MemoryDenyWriteExecute"
                | "ProtectKernelLogs"
                | "ProtectKernelModules"
                | "ProtectKernelTunables"
                | "ProtectControlGroups"
                | "SystemCallArchitectures"
                | "RestrictSUIDSGID",
                _,
            ) => {}
            _ => return false,
        }
    }
    found
}

// Reopen the search directory under the same identity, allowing /usr
// and /run to be separate filesystems.
fn search_dir(path: &Path, base: &Directory) -> io::Result<File> {
    let flags = OFlags::CLOEXEC | OFlags::DIRECTORY | OFlags::RDONLY | OFlags::NONBLOCK;
    let parent: File = openat2(CWD, path, flags, Mode::empty(), ResolveFlags::NO_SYMLINKS)?.into();
    let meta = parent.metadata()?;
    if base.identity()? != (meta.dev(), meta.ino()) {
        return Err(changed());
    }
    Ok(parent)
}

// systemd can merge drop-ins of an alias even if the canonical unit file
// itself is untouched. Check only top-level timer/service link names. Do
// not follow links or descend into enablement (.wants) directories.
fn reject_aliases(dir: &File, budget: &mut usize) -> io::Result<()> {
    let mut entries = Dir::read_from(dir)?;
    let mut link = [0_u8; 4096];
    while let Some(entry) = entries.read() {
        *budget = budget.checked_sub(1).ok_or_else(unsupported)?;
        let entry = entry?;
        if !matches!(entry.file_type(), FileType::Symlink | FileType::Unknown) {
            continue;
        }
        let name = entry.file_name().to_bytes();
        if !name.ends_with(b".timer") && !name.ends_with(b".service") {
            continue;
        }
        let count = match readlinkat_raw(dir, entry.file_name(), &mut link[..]) {
            Ok(n) if n < link.len() => n,
            // An unrelated unit may vanish or stop being a symlink while
            // systemd updates generated units. No link to inspect in either case.
            Err(rustix::io::Errno::INVAL | rustix::io::Errno::NOENT) => continue,
            _ => return Err(unsupported()),
        };
        let destination = Path::new(OsStr::from_bytes(&link[..count]));
        if destination
            .file_name()
            .is_some_and(|n| n == TIMER || n == SERVICE)
        {
            return Err(unsupported());
        }
    }
    Ok(())
}

fn list(parent: &File, child: &Directory, name: &str) -> io::Result<Vec<String>> {
    let flags = OFlags::CLOEXEC | OFlags::DIRECTORY | OFlags::RDONLY | OFlags::NONBLOCK;
    let fd: File = openat2(
        parent,
        name,
        flags,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_XDEV | ResolveFlags::NO_SYMLINKS,
    )?
    .into();
    let meta = fd.metadata()?;
    if child.identity()? != (meta.dev(), meta.ino()) {
        return Err(changed());
    }
    let mut entries = Dir::read_from(&fd)?;
    let mut names = Vec::new();
    for _ in 0..256 {
        let Some(entry) = entries.read() else {
            child.verify()?;
            return Ok(names);
        };
        let entry = entry?;
        if entry.file_name().to_bytes().ends_with(b".conf") {
            names.push(
                entry
                    .file_name()
                    .to_str()
                    .map_err(|_| unsupported())?
                    .to_owned(),
            );
        }
    }
    Err(unsupported())
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Context(String);

impl Context {
    pub fn inspect(
        root: &Path,
        uid: u32,
        gid: u32,
        expected: Option<&Snapshot>,
    ) -> io::Result<Self> {
        let etc = checked_dir(root, "etc", uid)?;
        let parent = checked_dir(root, ETC_DIR, uid)?;
        let vendor = checked_dir(root, VENDOR_DIR, uid)?;
        let usr = checked_dir(root, "usr", uid)?;
        let mut peers = String::new();
        for name in [TIMER, SERVICE] {
            let relative = Path::new("lib/systemd/system").join(name);
            let file = public(&usr, &vendor, &relative, gid, UNIT_LIMIT)?;
            if !compatible(text(&file)?, name) {
                return Err(unsupported());
            }
            peers.push_str(&proof::version(name, Some(&file)));
        }
        let mut seen = false;
        let mut entries = 16_384;
        for &rel in SEARCH_DIRS {
            let Some(base) = optional(checked_dir(root, rel, uid))? else {
                continue;
            };
            let search = search_dir(&root.join(rel), &base)?;
            reject_aliases(&search, &mut entries)?;
            if rel != VENDOR_DIR {
                // O_PATH + NOFOLLOW covers dangling masks too.
                base.require_absent(OsStr::new(TIMER))
                    .map_err(|_| unsupported())?;
                base.require_absent(OsStr::new(SERVICE))
                    .map_err(|_| unsupported())?;
            }
            // systemd also applies dash-truncated prefixes and type-wide
            // policies. Neither a later nor an earlier trigger may be lost.
            for name in [
                DROPS,
                "snapper-.timer.d",
                "timer.d",
                "snapper-timeline.service.d",
                "snapper-.service.d",
                "service.d",
            ] {
                let Some(dir) = optional(base.child(name.as_ref(), false, false))? else {
                    continue;
                };
                for file in list(&search, &dir, name)? {
                    if name == DROPS
                        && rel == ETC_DIR
                        && Path::new(PATH).file_name() == Some(file.as_ref())
                    {
                        if seen || expected.is_none() {
                            return Err(changed());
                        }
                        seen = true;
                    } else if name == DROPS && rel == VENDOR_DIR && file == ORDERING {
                        let source =
                            public(&base, &dir, &Path::new(DROPS).join(&file), gid, UNIT_LIMIT)?;
                        if text(&source)?.trim() != "[Unit]\nAfter=snapper-sync.service" {
                            return Err(unsupported());
                        }
                        peers.push_str(&proof::version(ORDERING, Some(&source)));
                    } else {
                        return Err(unsupported());
                    }
                }
            }
            base.verify()?;
        }
        if seen != expected.is_some() || read_public(&etc, gid)?.as_ref() != expected {
            return Err(changed());
        }
        parent.verify()?;
        vendor.verify()?;
        Ok(Self(peers))
    }

    pub fn version(&self, image: Option<&Snapshot>) -> String {
        let file = proof::version(SystemTarget::SnapperTimeline.id(), image);
        proof::content(&format!("snapper-time-v1/{file}"), Some(&self.0))
    }
}
