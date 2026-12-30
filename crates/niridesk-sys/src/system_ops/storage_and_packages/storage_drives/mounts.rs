//! A mount ID and dev_t identify the viewed filesystem. Parse kernel
//! tables without resolving targets. Only an explicit capacity request
//! may open a pinned directory and query its filesystem with fstatvfs.

use super::*;
use StorageIssue::*;
use rustix::fs::{AtFlags, CWD, Mode, OFlags, ResolveFlags, StatxFlags, fstatvfs, openat2, statx};
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Mount {
    pub id: u64,
    pub dev: (u32, u32),
    pub point: PathBuf,
    pub source: Option<String>,
    pub kind: String,
    pub readonly: bool,
    pub restricted: bool,
    root: String,
}

fn valid(s: &str) -> bool {
    !s.is_empty()
        && !s.contains('\u{fffd}')
        && !s
            .chars()
            .any(|c| c.is_control() || crate::text_sanitize::is_bidi_or_invisible_format(c))
}

fn device(raw: &str) -> Option<String> {
    let value = unescape_proc_mounts_field(raw);
    let dev = value.strip_prefix("/dev/")?;
    let name = dev.strip_prefix("mapper/").unwrap_or(dev);
    if !valid(name) || name.contains(['/', ':', '?', '@', '#', '=']) || matches!(name, "." | "..") {
        return None;
    }
    Some(value)
}

fn parse_line(line: &str) -> Option<Mount> {
    // mountinfo has optional fields before a literal separator. Keep
    // only access and restriction bits, never options or credentials.
    let (fixed, extra) = line.split_once(" - ")?;
    let mut fields = fixed.split_ascii_whitespace();
    let id = fields.next()?.parse().ok()?;
    let _parent = fields.next()?.parse::<u64>().ok()?;
    let (major, minor) = fields.next()?.split_once(':')?;
    let root = unescape_proc_mounts_field(fields.next()?);
    let point = unescape_proc_mounts_field(fields.next()?);
    let options = fields.next()?;
    let mut trailing = extra.split_ascii_whitespace();
    let kind = trailing.next()?;
    let source = device(trailing.next()?);
    let filesystem_options = trailing.next()?;
    if !point.starts_with('/') || point.contains('\0') || !root.starts_with('/') || !valid(kind) {
        return None;
    }
    Some(Mount {
        id,
        dev: (major.parse().ok()?, minor.parse().ok()?),
        point: PathBuf::from(point),
        source,
        kind: kind.into(),
        readonly: options
            .split(',')
            .chain(filesystem_options.split(','))
            .any(|s| s == "ro"),
        restricted: ["nosuid", "nodev", "noexec"]
            .iter()
            .all(|flag| options.split(',').any(|s| s == *flag)),
        root,
    })
}

pub(super) fn parse(raw: &str) -> Result<Vec<Mount>, StorageIssue> {
    let mut rows = Vec::new();
    let mut seen = BTreeSet::new();
    for line in raw.lines() {
        let row = parse_line(line).ok_or(Unavailable)?;
        if rows.len() >= 8192 || !seen.insert(row.id) {
            return Err(Unavailable);
        }
        rows.push(row);
    }
    if rows.is_empty() {
        return Err(Unavailable);
    }
    Ok(rows)
}

pub(super) fn read() -> Result<Vec<Mount>, StorageIssue> {
    let raw = crate::fs_safe::read_string_bounded_strict(
        Path::new("/proc/self/mountinfo"),
        2 * 1024 * 1024,
        true,
    )
    .map_err(|_| Unavailable)?;
    parse(&raw)
}

fn local(kind: &str) -> bool {
    matches!(
        kind,
        "ext2"
            | "ext3"
            | "ext4"
            | "xfs"
            | "btrfs"
            | "bcachefs"
            | "f2fs"
            | "vfat"
            | "exfat"
            | "ntfs"
            | "ntfs3"
            | "jfs"
            | "reiserfs"
            | "udf"
            | "iso9660"
            | "hfsplus"
            | "nilfs2"
            | "erofs"
    )
}

pub(super) fn unique(rows: &[Mount], target: &Path) -> bool {
    rows.iter().filter(|m| m.point == target).count() == 1
}

fn authorized(rows: &[Mount], target: &Mount) -> bool {
    // A hidden mount can have a different filesystem at the same path.
    // Also reject network/automount parents before any path traversal.
    local(&target.kind)
        && unique(rows, &target.point)
        && !rows.iter().any(|m| {
            target.point.starts_with(&m.point)
                && (matches!(
                    m.kind.as_str(),
                    "autofs" | "nfs" | "nfs4" | "cifs" | "9p" | "smb3" | "fuse"
                ) || m.kind.starts_with("fuse."))
        })
}

pub(super) fn populate(rows: &[Mount], out: &mut StorageOverview) {
    out.mounts_available = true;
    let mut seen = BTreeSet::new();
    let mut ambiguous = BTreeSet::new();
    for row in rows {
        if !seen.insert(&row.point) {
            ambiguous.insert(&row.point);
        }
    }
    for row in rows {
        let Some(source) = row.source.as_ref() else {
            continue;
        };
        if !local(&row.kind) && row.kind != "fuseblk" {
            continue;
        }
        if ambiguous.contains(&row.point) || !row.point.to_str().is_some_and(valid) {
            out.mounts_available = false;
            continue;
        }
        if out.mounts.len() >= 512 {
            out.mounts_available = false;
            break;
        }
        let disk = DiskTelemetry {
            mount_point: row.point.clone(),
            device: source.clone(),
            fs_type: row.kind.clone(),
            total_bytes: 0,
            available_bytes: 0,
            used_bytes: 0,
            usage_percent: 0.0,
        };
        if authorized(rows, row) {
            out.measurements
                .insert(row.point.clone(), CapacityQuery(row.clone()));
        }
        out.mounts.push(disk);
    }
}

/// A capacity ticket cannot be constructed from an arbitrary string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapacityQuery(Mount);

impl CapacityQuery {
    pub(super) fn matches(&self, disk: &DiskTelemetry) -> bool {
        self.0.source.as_ref() == Some(&disk.device)
            && self.0.kind == disk.fs_type
            && self.0.point == disk.mount_point
    }

    fn check(&self, rows: &[Mount]) -> Result<(), StorageIssue> {
        if !rows.contains(&self.0) || !authorized(rows, &self.0) {
            return Err(Changed);
        }
        Ok(())
    }

    fn inspect(&self) -> Result<DiskTelemetry, StorageIssue> {
        let row = &self.0;
        self.check(&read()?)?;
        let fd = openat2(
            CWD,
            &row.point,
            OFlags::CLOEXEC | OFlags::PATH | OFlags::DIRECTORY,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS,
        )
        .map_err(|_| Unavailable)?;
        let stamp = statx(
            &fd,
            "",
            AtFlags::EMPTY_PATH | AtFlags::NO_AUTOMOUNT,
            StatxFlags::MNT_ID | StatxFlags::BASIC_STATS,
        )
        .map_err(|_| Unavailable)?;
        if stamp.stx_mask & StatxFlags::MNT_ID.bits() == 0
            || stamp.stx_mnt_id != row.id
            || (stamp.stx_dev_major, stamp.stx_dev_minor) != row.dev
        {
            return Err(Changed);
        }
        let stat = fstatvfs(&fd).map_err(|_| Unavailable)?;
        self.check(&read()?)?;
        let block = if stat.f_frsize > 0 {
            stat.f_frsize
        } else {
            stat.f_bsize
        };
        let total = stat.f_blocks.checked_mul(block).ok_or(Unavailable)?;
        if total == 0 {
            return Err(Unavailable);
        }
        let free = stat.f_bfree.saturating_mul(block).min(total);
        let used = total - free;
        Ok(DiskTelemetry {
            mount_point: row.point.clone(),
            device: row.source.clone().ok_or(Changed)?,
            fs_type: row.kind.clone(),
            total_bytes: total,
            available_bytes: stat.f_bavail.saturating_mul(block).min(total),
            used_bytes: used,
            usage_percent: (used as f64 / total as f64 * 100.0) as f32,
        })
    }

    pub async fn read(self) -> Result<DiskTelemetry, StorageIssue> {
        // A removable disk can vanish during a kernel request. Bound
        // the UI wait even if the worker is still blocked in statvfs.
        tokio::time::timeout(
            std::time::Duration::from_secs(12),
            tokio::task::spawn_blocking(move || self.inspect()),
        )
        .await
        .map_err(|_| Unavailable)?
        .map_err(|_| Unavailable)?
    }
}
