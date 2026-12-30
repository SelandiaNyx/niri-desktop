//! Read-only inventory of early factory-reset bundles (YYYYMMDD-HHMMSS).
//! They predate KDL backups and can span unrelated user settings. Ignore
//! manifest paths, personal labels and file bodies. A bundle never creates a
//! review handle, cleanup candidate, replayable path or privileged request.

use super::super::manager::invalid;
use crate::fs_safe::transaction::Directory;
use rustix::fs::FileType;
use serde::Deserialize;
use std::{collections::BTreeSet, ffi::OsStr, io};

pub(super) const MAX_BUNDLES: usize = 64;

pub(super) fn date_id(name: &str) -> bool {
    // The original writer added a small decimal suffix on same-second
    // collisions. Accept only these ASCII shapes, never a path component.
    let mut parts = name.split('-');
    let digits = |s: &str, len: usize| s.len() == len && s.bytes().all(|v| v.is_ascii_digit());
    parts.next().is_some_and(|s| digits(s, 8))
        && parts.next().is_some_and(|s| digits(s, 6))
        && parts
            .next()
            .is_none_or(|s| (1..=6).contains(&s.len()) && digits(s, s.len()))
        && parts.next().is_none()
}

#[derive(Deserialize)]
struct Manifest {
    id: String,
    entries: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    key: String,
    stored: String,
    existed: bool,
}

pub(super) fn inspect(parent: &Directory, id: &str, ty: FileType) -> io::Result<usize> {
    if ty != FileType::Directory || !date_id(id) {
        return Err(invalid());
    }
    let dir = parent.child(OsStr::new(id), false, false)?;
    let bytes = dir
        .read(OsStr::new("manifest.json"), 64 * 1024)?
        .ok_or_else(invalid)?;
    let value: Manifest = serde_json::from_slice(&bytes.data)?;
    if value.id != id || value.entries.is_empty() || value.entries.len() > 64 {
        return Err(invalid());
    }
    let mut keys = BTreeSet::new();
    let mut count = 0;
    for entry in value.entries {
        let key = &entry.key;
        if key.is_empty()
            || key.len() > 64
            || !key
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c == b'_' || c.is_ascii_digit())
            || !keys.insert(entry.key.clone())
        {
            return Err(invalid());
        }
        if entry.existed {
            if entry.stored != format!("{key}.bak") {
                return Err(invalid());
            }
            count += 1;
        } else if !entry.stored.is_empty() {
            return Err(invalid());
        }
    }
    // Count only manifest entries, not contents. Never follow a .bak
    // entry or even read its data just to display the historical inventory.
    dir.child(OsStr::new("files"), false, false)?.verify()?;
    dir.verify()?;
    Ok(count)
}
