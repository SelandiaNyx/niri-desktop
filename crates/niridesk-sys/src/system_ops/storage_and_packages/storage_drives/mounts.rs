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
    // A bound namespace descriptor has a kernel name such as net:[123],
    // not an absolute root. Keep the mount in duplicate/overlap checks but
    // never expose it as a disk. Malformed device mount roots still fail.
    let nsfs = kind == "nsfs"
        && root.split_once(":[").is_some_and(|(name, tail)| {
            !name.is_empty()
                && name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
                && tail
                    .strip_suffix(']')
                    .is_some_and(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()))
        });
    if !point.starts_with('/')
        || point.contains('\0')
        || (!root.starts_with('/') && !nsfs)
        || !valid(kind)
    {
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

// mountinfo reports the superblock's device number. Btrfs getattr
// substitutes an anonymous device number per subvolume. Match a pinned
// mount ID and verify its filesystem type before accepting that difference.
// No other filesystem gets this exception.
#[derive(Debug, PartialEq, Eq)]
struct PinnedMount {
    row: Mount,
    inode_dev: (u32, u32),
}

fn pin(path: &Path, rows: &[Mount]) -> Result<(rustix::fd::OwnedFd, PinnedMount), StorageIssue> {
    let fd = openat2(
        CWD,
        path,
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
    if stamp.stx_mask & StatxFlags::MNT_ID.bits() == 0 {
        return Err(Unavailable);
    }
    let row = rows
        .iter()
        .find(|row| row.id == stamp.stx_mnt_id && path.starts_with(&row.point))
        .ok_or(Changed)?;
    let inode_dev = (stamp.stx_dev_major, stamp.stx_dev_minor);
    if row.kind == "btrfs" {
        let fs = rustix::fs::fstatfs(&fd).map_err(|_| Unavailable)?;
        if fs.f_type as u64 != libc::BTRFS_SUPER_MAGIC as u64 {
            return Err(Changed);
        }
    } else if row.dev != inode_dev {
        return Err(Changed);
    }
    Ok((
        fd,
        PinnedMount {
            row: row.clone(),
            inode_dev,
        },
    ))
}

/// A root cleanup may span Btrfs subvolumes but never a different
/// superblock, even when device strings or advertised sizes coincide.
#[derive(Debug, PartialEq, Eq)]
pub(in super::super) struct RootScope(Vec<PinnedMount>);

impl RootScope {
    fn allows(root: &Mount, candidate: &Mount) -> bool {
        !candidate.readonly
            && root.kind == candidate.kind
            && root.dev == candidate.dev
            && (root.kind != "btrfs" || root.source == candidate.source)
    }

    pub(in super::super) fn check(paths: &[PathBuf]) -> Result<Self, StorageIssue> {
        let rows = read()?;
        let (_, root) = pin(Path::new("/"), &rows)?;
        if root.row.point != Path::new("/") || paths.is_empty() {
            return Err(Unavailable);
        }
        let mut seen = Vec::with_capacity(paths.len() + 1);
        for path in paths {
            let (_, candidate) = pin(path, &rows)?;
            if !Self::allows(&root.row, &candidate.row) {
                return Err(Protected);
            }
            seen.push(candidate);
        }
        seen.push(root);
        let current = read()?;
        if seen.iter().any(|mount| !current.contains(&mount.row)) {
            return Err(Changed);
        }
        Ok(Self(seen))
    }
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
        let (fd, pinned) = pin(&row.point, std::slice::from_ref(row))?;
        if &pinned.row != row {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nonpath_namespace_roots_never_disable_local_storage_checks() {
        let raw = "1 2 0:7 net:[4026532300] /run/netns/test rw - nsfs nsfs rw\n2 1 0:38 /@ / rw - btrfs /dev/root rw";
        let rows = parse(raw).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].source, None);
        assert!(!authorized(&rows, &rows[0]));
        assert!(authorized(&rows, &rows[1]));
        for bad in [
            raw.replace("nsfs", "ext4"),
            raw.replace("net:[4026532300]", "net:[]"),
            raw.replace("net:", "../net:"),
        ] {
            assert!(parse(&bad).is_err());
        }
    }

    #[test]
    fn system_cleanup_enforces_the_filesystem_including_btrfs_subvolumes() {
        let root = parse_line("10 1 0:38 /@ / rw - btrfs /dev/mapper/main rw").unwrap();
        let mut log =
            parse_line("12 10 0:38 /@log /var/log rw - btrfs /dev/mapper/main rw").unwrap();
        assert!(RootScope::allows(&root, &log));
        log.dev = (0, 44);
        assert!(!RootScope::allows(&root, &log));
        log.dev = root.dev;
        log.readonly = true;
        assert!(!RootScope::allows(&root, &log));
        log.readonly = false;
        log.source = Some("/dev/other".into());
        assert!(!RootScope::allows(&root, &log));
        log.source = None;
        assert!(!RootScope::allows(&root, &log));
        let same = parse_line("11 10 8:2 / / rw - ext4 /dev/root rw").unwrap();
        assert!(RootScope::allows(&same, &same));
        assert!(!RootScope::allows(&same, &log));
    }
}
