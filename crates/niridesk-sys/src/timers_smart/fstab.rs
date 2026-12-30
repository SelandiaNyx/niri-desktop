//! Read-only boot mount inspector. Compare the configured source, type,
//! subvolume, selected flags and swap priority with local kernel tables.
//! No mounting, probing, elevation or traversal of mount targets. Raw
//! sources and mount options never leave the comparison layer.

mod identity;
mod options;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::system_ops::unescape_proc_mounts_field as decode;
use options::Options;
use serde::{Deserialize, Serialize};

const MAX_ENTRIES: usize = 512;
const MAX_LIVE: usize = 8192;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FstabStatus {
    Matched,
    Different,
    Optional,
    Inactive,
    Ambiguous,
    Unverified,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FstabDifference {
    Source,
    FileSystem,
    Subvolume,
    Option(String),
    Priority,
}

/// Only display-safe values. "live_mounted" requires positive identity,
/// filesystem type and subvolume evidence, independent of option drift.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FstabEntry {
    pub source: String,
    pub mountpoint: String,
    pub fs_type: String,
    pub options: String,
    pub dump: u8,
    pub pass: u8,
    pub live_mounted: bool,
    pub live_source: Option<String>,
    pub live_fs_type: Option<String>,
    pub status: FstabStatus,
    pub differences: Vec<FstabDifference>,
    pub options_hidden: bool,
    pub source_unverified: bool,
}

#[derive(Default)]
pub struct FstabReport {
    pub entries: Vec<FstabEntry>,
    pub available: bool,
    pub skipped: usize,
    pub truncated: bool,
}

struct Mounted<'a> {
    source: String,
    kind: &'a str,
    options: &'a str,
}

#[derive(Default)]
struct Mounts<'a> {
    // None as a map value represents a stacked mount. The old /proc/mounts
    // format has no parent IDs, so there is no safe "first visible" guess.
    rows: BTreeMap<String, Option<Mounted<'a>>>,
    incomplete: bool,
}

struct Tables<'a> {
    mounted: Option<Mounts<'a>>,
    swaps: Option<Vec<(String, i64)>>,
    disk: Option<&'a Path>,
}

fn lines(raw: &str) -> impl Iterator<Item = &str> {
    raw.lines()
        .map(str::trim_ascii)
        .filter(|s| !s.is_empty() && !s.starts_with('#'))
}

fn mounts(raw: &str) -> Option<Mounts<'_>> {
    let mut table = Mounts::default();
    for (i, line) in lines(raw).enumerate() {
        if i >= MAX_LIVE {
            return None;
        }
        let mut cols = line.split_ascii_whitespace();
        let (Some(src), Some(target), Some(kind), Some(options)) =
            (cols.next(), cols.next(), cols.next(), cols.next())
        else {
            table.incomplete = true;
            continue;
        };
        let point = decode(target);
        if !point.starts_with('/') || point.contains(['\0', '\u{fffd}']) {
            table.incomplete = true;
            continue;
        }
        table
            .rows
            .entry(identity::mount_key(&point).to_owned())
            .and_modify(|item| *item = None)
            .or_insert_with(|| {
                Some(Mounted {
                    source: decode(src),
                    kind,
                    options,
                })
            });
    }
    Some(table)
}

fn swaps(raw: &str, disk: Option<&Path>) -> Option<Vec<(String, i64)>> {
    let mut lines = lines(raw);
    let mut table = Vec::new();
    if lines.next()?.split_ascii_whitespace().next()? != "Filename" {
        return None;
    }
    for (i, line) in lines.enumerate() {
        if i >= MAX_ENTRIES {
            return None;
        }
        let mut cols = line.split_ascii_whitespace();
        let name = decode(cols.next()?);
        table.push((
            identity::alias(&name, disk).unwrap_or(name),
            cols.nth(3)?.parse().ok()?,
        ));
    }
    Some(table)
}

impl Tables<'_> {
    fn compare(
        &self,
        entry: &mut FstabEntry,
        source: &str,
        point: &str,
        kind: &str,
        options: &Options<'_>,
    ) {
        use FstabDifference as Diff;
        use FstabStatus::*;
        let inactive = if options.optional { Optional } else { Inactive };
        entry.status = Unavailable;
        if options.invalid || point.contains(['\0', '\u{fffd}']) || entry.fs_type == "…" {
            entry.status = Unverified;
            return;
        }
        if kind.eq_ignore_ascii_case("swap") {
            let Some(swaps) = &self.swaps else {
                return;
            };
            let mut found = None;
            let mut unresolved = false;
            // Resolve each symbolic source once. Neither a large swap
            // table nor repeated entries may multiply readlink calls.
            let resolved = identity::alias(source, self.disk);
            let source = resolved.as_deref().unwrap_or(source);
            for (device, priority) in swaps {
                match identity::same(source, device, None) {
                    Some(true) if found.is_some() => {
                        entry.status = Ambiguous;
                        return;
                    }
                    Some(true) => found = Some((device, *priority)),
                    Some(false) => (),
                    None => unresolved = true,
                }
            }
            let Some((device, priority)) = found else {
                entry.status = if unresolved { Unverified } else { inactive };
                return;
            };
            entry.live_source = Some(identity::source(device, true));
            entry.live_fs_type = Some("swap".into());
            if options.priority().is_some_and(|p| p != priority) {
                entry.differences.push(Diff::Priority);
            }
        } else {
            let Some(table) = &self.mounted else {
                return;
            };
            let Some(candidate) = table.rows.get(identity::mount_key(point)) else {
                entry.status = if table.incomplete {
                    Unavailable
                } else {
                    inactive
                };
                return;
            };
            let Some(actual) = candidate else {
                entry.status = Ambiguous;
                return;
            };
            entry.live_source = Some(identity::source(&actual.source, false));
            entry.live_fs_type = Some(identity::kind(actual.kind));
            let live = Options::parse(actual.options);
            if live.invalid || actual.kind == "autofs" || options.bind {
                // A systemd automount stub is not proof of the underlying
                // volume. Checking the directory could activate the mount.
                entry.status = Unverified;
                return;
            }
            match identity::same(source, &actual.source, self.disk) {
                Some(false) => entry.differences.push(Diff::Source),
                None => entry.source_unverified = true,
                Some(true) => (),
            }
            if kind != "auto" && !kind.split(',').any(|k| k == actual.kind) {
                entry.differences.push(Diff::FileSystem);
            }
            options.compare(&live, &mut entry.differences);
        }
        entry.live_mounted = !entry.source_unverified
            && entry
                .differences
                .iter()
                .all(|diff| matches!(diff, Diff::Option(_) | Diff::Priority));
        entry.status = if !entry.differences.is_empty() {
            Different
        } else if entry.source_unverified {
            Unverified
        } else {
            Matched
        };
    }
}

fn inspect(
    raw: &str,
    live: Option<&str>,
    active: Option<&str>,
    disk: Option<&Path>,
) -> FstabReport {
    let tables = Tables {
        mounted: live.and_then(mounts),
        swaps: active.and_then(|s| swaps(s, disk)),
        disk,
    };
    let mut report = FstabReport {
        available: true,
        ..Default::default()
    };
    let mut first = BTreeMap::new();
    let mut duplicates = BTreeSet::new();
    for line in lines(raw) {
        if report.entries.len() >= MAX_ENTRIES {
            report.truncated = true;
            break;
        }
        let mut cols = line.split_ascii_whitespace();
        let (Some(src), Some(target), Some(kind), Some(options)) =
            (cols.next(), cols.next(), cols.next(), cols.next())
        else {
            report.skipped += 1;
            continue;
        };
        let swap = kind.eq_ignore_ascii_case("swap");
        let source = decode(src);
        let point = decode(target);
        if !swap && !point.starts_with('/') {
            report.skipped += 1;
            continue;
        }
        let options = Options::parse(options);
        let mut entry = FstabEntry {
            source: identity::source(&source, swap),
            mountpoint: identity::target(&point),
            fs_type: identity::kind(kind),
            options: options.display.clone(),
            dump: cols.next().and_then(|s| s.parse().ok()).unwrap_or(0),
            pass: cols.next().and_then(|s| s.parse().ok()).unwrap_or(0),
            live_mounted: false,
            live_source: None,
            live_fs_type: None,
            status: FstabStatus::Unverified,
            differences: Vec::new(),
            source_unverified: false,
            options_hidden: options.hidden,
        };
        tables.compare(&mut entry, &source, &point, kind, &options);
        // "none" is the conventional swap target, not a shared mountpoint.
        let key = if swap {
            source
        } else {
            identity::mount_key(&point).to_owned()
        };
        let i = report.entries.len();
        if let Some(previous) = first.insert((swap, key), i) {
            duplicates.extend([previous, i]);
        }
        report.entries.push(entry);
    }
    for i in duplicates {
        let row = &mut report.entries[i];
        row.status = FstabStatus::Ambiguous;
        row.live_mounted = false;
    }
    report
}

/// Pure parser. Token references require an explicit alias directory;
/// the string-only interface must never consult the current machine.
pub fn parse_fstab_with_live_mounts(raw: &str, live: &str, swaps: Option<&str>) -> Vec<FstabEntry> {
    parse_fstab_with_live_mounts_and_disk_dir(raw, live, swaps, None)
}

pub(super) fn parse_fstab_with_live_mounts_and_disk_dir(
    raw: &str,
    live: &str,
    swaps: Option<&str>,
    disk: Option<&Path>,
) -> Vec<FstabEntry> {
    inspect(raw, Some(live), swaps, disk).entries
}

fn read(path: &Path, mounts: &Path, swaps: Option<&Path>, disk: Option<&Path>) -> FstabReport {
    use crate::fs_safe::read_string_bounded_strict as load;
    let Ok(raw) = load(path, 512 * 1024, true) else {
        return FstabReport::default();
    };
    let live = load(mounts, 1024 * 1024, true).ok();
    let active = swaps.and_then(|path| load(path, 256 * 1024, true).ok());
    inspect(&raw, live.as_deref(), active.as_deref(), disk)
}

pub fn probe_fstab_mounts_from(
    path: &Path,
    mounts: &Path,
    swaps: Option<&Path>,
) -> Vec<FstabEntry> {
    read(path, mounts, swaps, None).entries
}

/// Keep absent or unreadable tables distinct from empty ones. /proc/mounts
/// itself is a symlink, so use the final regular procfs entry directly.
pub async fn inspect_fstab_mounts() -> FstabReport {
    tokio::task::spawn_blocking(|| {
        read(
            Path::new("/etc/fstab"),
            Path::new("/proc/self/mounts"),
            Some(Path::new("/proc/swaps")),
            Some(Path::new("/dev/disk")),
        )
    })
    .await
    .unwrap_or_default()
}

pub async fn probe_fstab_mounts() -> Vec<FstabEntry> {
    inspect_fstab_mounts().await.entries
}
