//! Bounded, unprivileged hostname evidence. hostnamed rewrites the entire
//! static file, so comments, templates, links, unusual metadata and aliases
//! that could redirect the new name cannot be silently normalized.
//! Keep a digest of the hosts file, never the machine's alias list.

use super::{HostnameIssue as E, HostnameState};
use crate::fs_safe::read_string_with_metadata_bounded_strict;
use std::{fs::Metadata, io::ErrorKind, os::unix::fs::MetadataExt, path::Path};

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Stamp {
    dev: u64,
    ino: u64,
    length: u64,
    changed: (i64, i64),
    modified: (i64, i64),
}

impl Stamp {
    fn from(m: &Metadata) -> Self {
        Self {
            dev: m.dev(),
            ino: m.ino(),
            length: m.len(),
            changed: (m.ctime(), m.ctime_nsec()),
            modified: (m.mtime(), m.mtime_nsec()),
        }
    }
}

fn trusted(path: &Path, uid: u32) -> bool {
    path.symlink_metadata()
        .is_ok_and(|m| m.is_dir() && m.uid() == uid && m.mode() & 0o022 == 0)
}

fn read(
    path: &Path,
    uid: u32,
    limit: usize,
    static_file: bool,
) -> Result<Option<(Stamp, String)>, E> {
    let (m, raw) = match read_string_with_metadata_bounded_strict(path, limit, true) {
        Ok(v) => v,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(E::Custom),
    };
    // A different SELinux label or POSIX ACL may not survive a replacement.
    // Preserve those records intact. Read-only alias inspection never rewrites
    // metadata and therefore does not need the same presentation restrictions.
    if m.uid() != uid
        || m.mode() & 0o022 != 0
        || m.nlink() != 1
        || (static_file
            && ((uid == 0 && m.gid() != 0)
                || m.mode() & 0o7777 != 0o644
                || rustix::fs::llistxattr_query(path).ok() != Some(0)))
    {
        return Err(E::Custom);
    }
    let stamp = Stamp::from(&m);
    let after = path.symlink_metadata().map_err(|_| E::Changed)?;
    if !after.is_file() || Stamp::from(&after) != stamp || m.len() != raw.len() as u64 {
        return Err(E::Changed);
    }
    Ok(Some((stamp, raw)))
}

fn canonical(raw: &str) -> Result<&str, E> {
    let name = raw.strip_suffix('\n').ok_or(E::Custom)?;
    // A prior fully-qualified name is a valid inverse even though this card
    // offers only one short label for new names. Never expand '?' templates.
    if name.len() > 64
        || name.ends_with('.')
        || !niridesk_config::hosts::hostname(name).is_ok_and(|v| v == name)
    {
        return Err(E::Custom);
    }
    Ok(name)
}

fn same(alias: &str, candidate: &str) -> bool {
    alias.trim_end_matches('.').eq_ignore_ascii_case(candidate)
}

fn check_aliases(raw: &str, current: &str, proposed: Option<&str>) -> Result<bool, E> {
    let mut maps_current = false;
    for line in raw.lines() {
        let record = line.split('#').next().unwrap_or_default();
        if record.chars().any(|c| c.is_control() && c != '\t') {
            return Err(E::AliasesUnavailable);
        }
        let mut columns = record.split_ascii_whitespace();
        let Some(address) = columns.next() else {
            continue;
        };
        if address.parse::<std::net::IpAddr>().is_err() {
            return Err(E::AliasesUnavailable);
        }
        for token in columns {
            maps_current |= same(token, current);
            if proposed.is_some_and(|name| !same(current, name) && same(token, name)) {
                return Err(E::Alias);
            }
        }
    }
    Ok(maps_current)
}

/// Only a canonical kernel value may be shown on a read-only card. Never
/// display comments from a custom file, or invent a fallback name.
pub(super) fn display_only(kernel: &Path) -> Option<String> {
    let raw = crate::fs_safe::read_string_bounded_strict(kernel, 256, true).ok()?;
    canonical(&raw).ok().map(str::to_owned)
}

pub(super) fn inspect(proposed: Option<&str>) -> Result<HostnameState, E> {
    observe(
        Path::new("/etc"),
        Path::new("/proc/sys/kernel/hostname"),
        0,
        proposed,
    )
}

pub(super) fn observe(
    etc: &Path,
    kernel: &Path,
    uid: u32,
    proposed: Option<&str>,
) -> Result<HostnameState, E> {
    if !trusted(etc, uid) {
        return Err(E::Custom);
    }
    let current = crate::fs_safe::read_string_bounded_strict(kernel, 256, true)
        .map_err(|_| E::Unavailable)?;
    let current = canonical(&current).map_err(|_| E::Transient)?.to_owned();
    let file = read(&etc.join("hostname"), uid, 4096, true)?;
    let (saved, stamp) = if let Some((stamp, raw)) = file {
        let name = canonical(&raw)?;
        if current != name {
            return Err(E::Transient);
        }
        (Some(name.to_owned()), Some(stamp))
    } else {
        (None, None)
    };
    let aliases =
        read(&etc.join("hosts"), uid, 1024 * 1024, false).map_err(|_| E::AliasesUnavailable)?;
    let text = aliases.as_ref().map(|(_, s)| s.as_str());
    let old_alias = check_aliases(text.unwrap_or_default(), &current, proposed)?;
    Ok(HostnameState {
        current,
        saved,
        stamp,
        old_alias,
        aliases: niridesk_config::proof::content("hostname-aliases", text),
    })
}
