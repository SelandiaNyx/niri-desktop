//! Offline tzdata discovery. Retain the spelling of an installed alias in
//! /etc/localtime; canonicalization is for containment, never for choosing
//! the displayed name. The optional /etc/timezone is only a hint for a
//! regular file and needs a byte-exact match. No D-Bus or subprocesses.

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::fs_safe::{read_bytes_bounded_strict, read_string_bounded_strict};

const ZONE_LIMIT: usize = 256 * 1024;
const INDEX_LIMIT: usize = 1024 * 1024;
const LIST_LIMIT: usize = 1024;

pub(super) fn identifier(value: &str) -> Option<&str> {
    let name = value.trim_matches(' ');
    // The allowlist intentionally excludes dots, controls and all Unicode
    // whitespace. Do not use trim(), even before this test.
    if name.is_empty()
        || name.len() > 64
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/_+-".contains(&b))
        || name.split('/').any(str::is_empty)
        || matches!(
            name.split('/').next(),
            Some("right" | "posix" | "localtime" | "posixrules")
        )
    {
        return None;
    }
    Some(name)
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Source {
    Link {
        dev: u64,
        ino: u64,
        ctime: (i64, i64),
    },
    Absent,
    Copy,
    Unknown,
}

/// An observed system zone. Private source fields prevent constructing a
/// write token from text copied out of an untrusted configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SystemTimezone {
    name: Option<String>,
    source: Source,
}

impl SystemTimezone {
    pub fn read() -> Self {
        ZoneFiles::system().observe()
    }
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }
    pub fn can_change(&self) -> bool {
        matches!(self.source, Source::Link { .. } | Source::Absent)
    }
}

pub(super) struct ZoneFiles {
    pub(super) root: PathBuf,
    pub(super) etc: PathBuf,
}

impl ZoneFiles {
    pub(super) fn system() -> Self {
        Self {
            root: "/usr/share/zoneinfo".into(),
            etc: "/etc".into(),
        }
    }

    fn data(&self, name: &str) -> Option<Vec<u8>> {
        if identifier(name)? != name {
            return None;
        }
        // Aliases may be relative symlinks. Only follow them inside the
        // installed tree. Reject aliases to localtime, devices or other files.
        let root = fs::canonicalize(&self.root).ok()?;
        let path = fs::canonicalize(self.root.join(name)).ok()?;
        let relative = path.strip_prefix(root).ok()?.to_str()?;
        if identifier(relative)? != relative {
            return None;
        }
        let bytes = read_bytes_bounded_strict(&path, ZONE_LIMIT, true).ok()?;
        valid_tzif(&bytes).then_some(bytes)
    }

    pub(super) fn valid(&self, name: &str) -> bool {
        self.data(name).is_some()
    }

    fn linked_name(&self, path: &Path) -> Option<String> {
        let dest = fs::read_link(path).ok()?;
        let target = if dest.is_absolute() {
            dest
        } else {
            self.etc.join(dest)
        };
        // Resolve the exact common relative form lexically; canonicalizing
        // it here would turn aliases such as US/Eastern into another name.
        let relative = target.strip_prefix(&self.root).ok().or_else(|| {
            let parent = self.etc.parent()?;
            let root = self.root.strip_prefix(parent).ok()?;
            target.strip_prefix(self.etc.join("..").join(root)).ok()
        })?;
        let name = relative.to_str()?;
        self.valid(name).then(|| name.to_owned())
    }

    pub(super) fn observe(&self) -> SystemTimezone {
        let path = self.etc.join("localtime");
        let unknown = SystemTimezone {
            name: None,
            source: Source::Unknown,
        };
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && self.etc.is_dir() => {
                // systemd and glibc interpret absence as UTC. Permission
                // errors and dangling links are not equivalent to absence.
                SystemTimezone {
                    name: Some("UTC".into()),
                    source: Source::Absent,
                }
            }
            Ok(meta) if meta.is_symlink() => {
                let Some(name) = self.linked_name(&path) else {
                    return unknown;
                };
                let source = Source::Link {
                    dev: meta.dev(),
                    ino: meta.ino(),
                    ctime: (meta.ctime(), meta.ctime_nsec()),
                };
                SystemTimezone {
                    name: Some(name),
                    source,
                }
            }
            Ok(meta) if meta.is_file() => {
                let name = read_string_bounded_strict(&self.etc.join("timezone"), 4096, true)
                    .ok()
                    .map(|raw| raw.trim_end_matches(['\r', '\n']).to_owned())
                    .filter(|name| {
                        self.data(name).is_some_and(|reference| {
                            read_bytes_bounded_strict(&path, ZONE_LIMIT, true)
                                .is_ok_and(|actual| actual == reference)
                        })
                    });
                SystemTimezone {
                    name,
                    source: Source::Copy,
                }
            }
            _ => unknown,
        }
    }

    pub(super) fn list(&self) -> Vec<String> {
        let mut names = BTreeSet::<String>::new();
        // Distributions ship different subsets. tzdata.zi includes links,
        // zone.tab can include more geographic names than zone1970.tab.
        for index in ["tzdata.zi", "zone1970.tab", "zone.tab"] {
            let Ok(raw) = read_string_bounded_strict(&self.root.join(index), INDEX_LIMIT, true)
            else {
                continue;
            };
            for line in raw.lines().take(20_000) {
                if names.len() >= LIST_LIMIT {
                    break;
                }
                let mut columns = line.split_ascii_whitespace();
                let Some(first) = columns.next() else {
                    continue;
                };
                if first.starts_with('#') {
                    continue;
                }
                let candidate = match (index, first) {
                    ("tzdata.zi", "Z" | "Zone") => columns.next(),
                    ("tzdata.zi", "L" | "Link") => columns.nth(1),
                    ("tzdata.zi", _) => None,
                    _ => columns.nth(1),
                };
                if let Some(name) = candidate.and_then(identifier) {
                    names.insert(name.to_owned());
                }
            }
        }
        // An index may have survived a partial tzdata installation. It is
        // not useful unless it still points to at least one valid file.
        names.retain(|name| self.valid(name));
        if names.is_empty() {
            // Minimal installations can have usable TZif files with no
            // indexes. Never recurse through a directory symlink.
            let mut budget = 4096usize;
            self.walk(&self.root, 0, &mut budget, &mut names);
            names.retain(|name| self.valid(name));
        }
        if self.valid("UTC") {
            names.insert("UTC".into());
        }
        if let Some(name) = self.observe().name
            && self.valid(&name)
        {
            names.insert(name);
        }
        names.into_iter().collect()
    }

    fn walk(&self, path: &Path, depth: usize, budget: &mut usize, names: &mut BTreeSet<String>) {
        let Ok(entries) = fs::read_dir(path) else {
            return;
        };
        for entry in entries.flatten() {
            if names.len() >= LIST_LIMIT || *budget == 0 {
                break;
            }
            *budget -= 1;
            let child = entry.path();
            let Some(name) = child
                .strip_prefix(&self.root)
                .ok()
                .and_then(Path::to_str)
                .and_then(identifier)
            else {
                continue;
            };
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() && depth < 4 {
                self.walk(&child, depth + 1, budget, names);
            } else if kind.is_file() || kind.is_symlink() {
                names.insert(name.to_owned());
            }
        }
    }
}

/// RFC 9636 sections 3.1–3.3. Validate block boundaries and array indexes
/// before passing the name to GLib. A plausible 32-bit prefix on its own
/// is not a valid modern file. Time conversion itself remains GLib's job.
fn valid_tzif(bytes: &[u8]) -> bool {
    fn block(bytes: &[u8], width: usize, version: u8) -> Option<&[u8]> {
        let header = bytes.get(..44)?;
        if !header.starts_with(b"TZif") || header[4] != version {
            return None;
        }
        let count = |i: usize| -> Option<usize> {
            let offset = 20 + i * 4;
            Some(u32::from_be_bytes(header.get(offset..offset + 4)?.try_into().ok()?) as usize)
        };
        let (ut, std, leaps, transitions, types, names) = (
            count(0)?,
            count(1)?,
            count(2)?,
            count(3)?,
            count(4)?,
            count(5)?,
        );
        if !(1..=256).contains(&types)
            || names == 0
            || (ut != 0 && ut != types)
            || (std != 0 && std != types)
        {
            return None;
        }
        // All counts are u32. Checking products and sums keeps the offset
        // calculation valid even on a narrower host running unit tests.
        let ids = 44usize.checked_add(width.checked_mul(transitions)?)?;
        let records = ids.checked_add(transitions)?;
        let labels = records.checked_add(6 * types)?;
        let end = labels.checked_add(names)?;
        let next = end
            .checked_add((width + 4).checked_mul(leaps)?)?
            .checked_add(ut + std)?;
        let rest = bytes.get(next..)?;
        if bytes
            .get(ids..records)?
            .iter()
            .any(|&idx| idx as usize >= types)
            || bytes
                .get(records..labels)?
                .as_chunks::<6>()
                .0
                .iter()
                .any(|row| row[4] > 1 || row[5] as usize >= names)
            || bytes.get(end - 1) != Some(&0)
        {
            return None;
        }
        Some(rest)
    }
    let Some(&version) = bytes.get(4) else {
        return false;
    };
    let Some(rest) = block(bytes, 4, version) else {
        return false;
    };
    match version {
        0 => rest.is_empty(),
        b'2'..=b'4' => block(rest, 8, version).is_some_and(|footer| {
            footer.len() >= 2
                && footer.starts_with(b"\n")
                && footer.ends_with(b"\n")
                && footer[1..footer.len() - 1].iter().all(u8::is_ascii_graphic)
        }),
        _ => false,
    }
}
