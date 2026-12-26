//! Strictly read-only `/etc/fstab` mount table inspector cross-referenced with `/proc/mounts`
//! and `/proc/swaps`.
//!
//! - **Owns**: `FstabEntry`, pure parser (`parse_fstab_with_live_mounts`), file-based reader
//!   (`probe_fstab_mounts_from`), and async `/etc/fstab` probe (`probe_fstab_mounts`).
//! - **Does NOT own**: Modifying `/etc/fstab` (explicitly prohibited by `AGENTS.md` boot safety
//!   boundaries), `statvfs` capacity queries, or UDisks2 mounting (`storage_and_packages.rs`).
//! - **Safety & degradation boundaries**: Missing `/etc/fstab`, `/proc/mounts`, or `/proc/swaps`
//!   degrades cleanly to empty vectors without panicking or mutating disk state.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::system_ops::unescape_proc_mounts_field;
use crate::window_rules::is_bidi_format_char;

const MAX_FSTAB_ENTRIES: usize = 512;
const MAX_FSTAB_FIELD_CHARS: usize = 512;

fn sanitize_fstab_field(raw: &str) -> String {
    raw.chars()
        .filter(|&c| !c.is_control() && !is_bidi_format_char(c))
        .take(MAX_FSTAB_FIELD_CHARS)
        .collect()
}

fn is_safe_disk_id_segment(seg: &str) -> bool {
    !seg.is_empty()
        && seg != "."
        && seg != ".."
        && !seg.contains('/')
        && !seg.contains('\0')
        && !seg.contains("..")
}

/// Structured `/etc/fstab` record enriched with live mount status from `/proc/mounts` and `/proc/swaps`.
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
}

fn normalize_mountpoint_key(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed == "/" {
        "/".to_string()
    } else {
        trimmed.trim_end_matches('/').to_string()
    }
}

fn resolve_source_device_path(spec: &str, disk_by_dir: Option<&Path>) -> Option<String> {
    let base = disk_by_dir.unwrap_or_else(|| Path::new("/dev/disk"));
    if spec.starts_with("/dev/") {
        if spec.contains('\0')
            || Path::new(spec)
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return None;
        }
        return fs::canonicalize(spec)
            .ok()
            .and_then(|p| p.to_str().map(ToOwned::to_owned))
            .or_else(|| Some(spec.to_string()));
    }
    let link = if let Some(uuid) = spec.strip_prefix("UUID=") {
        if !is_safe_disk_id_segment(uuid) {
            return None;
        }
        base.join("by-uuid").join(uuid)
    } else if let Some(puuid) = spec.strip_prefix("PARTUUID=") {
        if !is_safe_disk_id_segment(puuid) {
            return None;
        }
        base.join("by-partuuid").join(puuid)
    } else {
        let label = spec.strip_prefix("LABEL=")?;
        if !is_safe_disk_id_segment(label) {
            return None;
        }
        base.join("by-label").join(label)
    };
    fs::canonicalize(link)
        .ok()
        .and_then(|p| p.to_str().map(ToOwned::to_owned))
}

fn parse_proc_mounts_map(raw: &str) -> HashMap<String, Vec<(String, String, String)>> {
    let mut map: HashMap<String, Vec<(String, String, String)>> = HashMap::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = trimmed.split_whitespace().collect();
        if cols.len() < 4 {
            continue;
        }
        let dev = unescape_proc_mounts_field(cols[0]);
        let mp = normalize_mountpoint_key(&unescape_proc_mounts_field(cols[1]));
        let fstype = cols[2].to_string();
        let opts = cols[3].to_string();
        map.entry(mp).or_default().push((dev, fstype, opts));
    }
    map
}

fn parse_proc_swaps_devices(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in raw.lines().skip(1) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(dev) = trimmed.split_whitespace().next() {
            let canon = fs::canonicalize(dev)
                .ok()
                .and_then(|p| p.to_str().map(ToOwned::to_owned))
                .unwrap_or_else(|| dev.to_string());
            out.push(canon);
        }
    }
    out
}

fn extract_subvol_opt(options: &str) -> Option<&str> {
    options
        .split(',')
        .find_map(|opt| opt.strip_prefix("subvol="))
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Pure, deterministic parser for `/etc/fstab` content paired with `/proc/mounts` and optional
/// `/proc/swaps` content. Skips comments and blank lines; strictly read-only.
pub fn parse_fstab_with_live_mounts(
    fstab_raw: &str,
    proc_mounts_raw: &str,
    proc_swaps_raw: Option<&str>,
) -> Vec<FstabEntry> {
    parse_fstab_with_live_mounts_and_disk_dir(fstab_raw, proc_mounts_raw, proc_swaps_raw, None)
}

pub(super) fn parse_fstab_with_live_mounts_and_disk_dir(
    fstab_raw: &str,
    proc_mounts_raw: &str,
    proc_swaps_raw: Option<&str>,
    disk_by_dir: Option<&Path>,
) -> Vec<FstabEntry> {
    let live_mounts = parse_proc_mounts_map(proc_mounts_raw);
    let active_swaps = proc_swaps_raw.map(parse_proc_swaps_devices).unwrap_or_default();
    let mut entries = Vec::new();

    for line in fstab_raw.lines() {
        if entries.len() >= MAX_FSTAB_ENTRIES {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = trimmed.split_whitespace().collect();
        if cols.len() < 4 {
            continue;
        }

        let source = sanitize_fstab_field(&unescape_proc_mounts_field(cols[0]));
        let mountpoint = sanitize_fstab_field(&unescape_proc_mounts_field(cols[1]));
        let fs_type = sanitize_fstab_field(cols[2]);
        let options = sanitize_fstab_field(cols[3]);
        let dump = cols
            .get(4)
            .and_then(|s| s.parse::<u8>().ok())
            .unwrap_or(0);
        let pass = cols
            .get(5)
            .and_then(|s| s.parse::<u8>().ok())
            .unwrap_or(0);

        let (live_mounted, live_source, live_fs_type) = if fs_type.eq_ignore_ascii_case("swap") {
            let resolved = resolve_source_device_path(&source, disk_by_dir);
            let matched = resolved
                .as_deref()
                .and_then(|r| active_swaps.iter().find(|s| s.as_str() == r))
                .cloned()
                .or_else(|| {
                    active_swaps
                        .iter()
                        .find(|s| *s == &source)
                        .cloned()
                });
            match matched {
                Some(dev) => (true, Some(dev), Some("swap".to_string())),
                None => (false, None, None),
            }
        } else {
            let key = normalize_mountpoint_key(&mountpoint);
            let wanted_subvol = extract_subvol_opt(&options);
            let matched = live_mounts.get(&key).and_then(|candidates| {
                if let Some(subvol) = wanted_subvol {
                    candidates
                        .iter()
                        .find(|(_, _, opts)| extract_subvol_opt(opts) == Some(subvol))
                        .or_else(|| candidates.first())
                } else {
                    candidates.first()
                }
            });
            match matched {
                Some((dev, fstype, _)) => (true, Some(dev.clone()), Some(fstype.clone())),
                None => (false, None, None),
            }
        };

        entries.push(FstabEntry {
            source,
            mountpoint,
            fs_type,
            options,
            dump,
            pass,
            live_mounted,
            live_source: live_source.map(|s| sanitize_fstab_field(&s)),
            live_fs_type: live_fs_type.map(|s| sanitize_fstab_field(&s)),
        });
    }

    entries
}

/// Read-only probe reading `fstab_path`, `proc_mounts_path`, and optional `proc_swaps_path`.
pub fn probe_fstab_mounts_from(
    fstab_path: &Path,
    proc_mounts_path: &Path,
    proc_swaps_path: Option<&Path>,
) -> Vec<FstabEntry> {
    let Ok(fstab_raw) = crate::fs_safe::read_string_bounded_strict(fstab_path, 512 * 1024, false)
    else {
        return Vec::new();
    };
    let proc_mounts_raw =
        crate::fs_safe::read_string_bounded_strict(proc_mounts_path, 1024 * 1024, false)
            .unwrap_or_default();
    let proc_swaps_raw = proc_swaps_path
        .and_then(|p| crate::fs_safe::read_string_bounded_strict(p, 256 * 1024, false).ok());
    parse_fstab_with_live_mounts(&fstab_raw, &proc_mounts_raw, proc_swaps_raw.as_deref())
}

/// Read-only probe of `/etc/fstab` cross-referenced with live `/proc/mounts` and `/proc/swaps`.
pub async fn probe_fstab_mounts() -> Vec<FstabEntry> {
    tokio::task::spawn_blocking(|| {
        probe_fstab_mounts_from(
            Path::new("/etc/fstab"),
            Path::new("/proc/mounts"),
            Some(Path::new("/proc/swaps")),
        )
    })
    .await
    .unwrap_or_default()
}
