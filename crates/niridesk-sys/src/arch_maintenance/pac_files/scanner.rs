//! Bounded metadata-only package audit. Never open a leaf or generate a diff here.
//! Each queued directory is resolved beneath a pinned root without following
//! symlinks, bind mounts or automount links. A partial scan is never a clean bill.

use std::collections::VecDeque;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use rustix::fs::{
    AtFlags, CWD, Dir, FileType, Mode, OFlags, ResolveFlags, Stat, fstat, openat2, statat,
};
use rustix::io::Errno;

use super::sanitize::sanitize_display_path;
use super::validate::{
    detect_pac_kind_and_live_name, has_parent_dir_traversal, is_protected_pac_path,
};
use super::{
    ETC_ROOT_PATH, MAX_DISPLAY_PATH_CHARS, MAX_HARD_SCAN_DEPTH, MAX_HARD_SCAN_ENTRIES,
    MAX_REVIEW_BYTES, PACNEW_SCAN_MAX_DEPTH, PACNEW_SCAN_MAX_ENTRIES, PacFileAccess, PacFileEntry,
    PacScanReport,
};

pub fn scan_pac_files() -> PacScanReport {
    scan_pac_files_in(Path::new(ETC_ROOT_PATH))
}

pub fn scan_pac_files_in(etc_root: &Path) -> PacScanReport {
    scan_pac_files_in_with_limits(etc_root, PACNEW_SCAN_MAX_DEPTH, PACNEW_SCAN_MAX_ENTRIES)
}

impl PacScanReport {
    pub fn incomplete(&self) -> bool {
        self.truncated_by_limit || self.skipped_unreadable_dirs != 0
    }
}

/// NO_XDEV applies *inside* the chosen root, so systems with a separate
/// /etc still work. No fallback through a path on unsupported kernels.
pub fn scan_pac_files_in_with_limits(
    etc_root: &Path,
    max_depth: usize,
    max_entries: usize,
) -> PacScanReport {
    let mut report = PacScanReport::default();
    let max_depth = max_depth.min(MAX_HARD_SCAN_DEPTH);
    let max_entries = max_entries.min(MAX_HARD_SCAN_ENTRIES);
    if max_entries == 0 {
        report.truncated_by_limit = true;
        return report;
    }
    if !etc_root.is_absolute() || has_parent_dir_traversal(etc_root) {
        report.skipped_unreadable_dirs = 1;
        return report;
    }
    let flags =
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY | OFlags::NONBLOCK | OFlags::NOFOLLOW;
    let Ok(anchor) = openat2(
        CWD,
        etc_root,
        flags,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    ) else {
        report.skipped_unreadable_dirs = 1;
        return report;
    };
    let Ok(base) = fstat(&anchor) else {
        report.skipped_unreadable_dirs = 1;
        return report;
    };
    let owner = if etc_root == Path::new(ETC_ROOT_PATH) {
        (0, 0)
    } else {
        (base.st_uid, base.st_gid)
    };
    let trusted = base.st_uid == owner.0 && base.st_mode & 0o022 == 0;
    let mut queue = VecDeque::from([(PathBuf::new(), 0usize, trusted)]);
    let at = AtFlags::SYMLINK_NOFOLLOW | AtFlags::NO_AUTOMOUNT;
    'scan: while let Some((subdir, depth, trusted)) = queue.pop_front() {
        if report.scanned_entries == max_entries {
            report.truncated_by_limit = true;
            break;
        }
        let rel = if subdir.as_os_str().is_empty() {
            Path::new(".")
        } else {
            &subdir
        };
        let flags2 = ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV;
        let Ok(fd) = openat2(&anchor, rel, flags, Mode::empty(), flags2) else {
            report.skipped_unreadable_dirs += 1;
            continue;
        };
        let Ok(dir) = Dir::read_from(&fd) else {
            report.skipped_unreadable_dirs += 1;
            continue;
        };
        for child in dir {
            let Ok(child) = child else {
                report.skipped_unreadable_dirs += 1;
                break;
            };
            let name = OsStr::from_bytes(child.file_name().to_bytes());
            if name == "." || name == ".." {
                continue;
            }
            if report.scanned_entries == max_entries {
                report.truncated_by_limit = true;
                break 'scan;
            }
            report.scanned_entries += 1;
            let Ok(meta) = statat(&fd, name, at) else {
                report.skipped_unreadable_dirs += 1;
                continue;
            };
            match FileType::from_raw_mode(meta.st_mode) {
                FileType::Directory if depth < max_depth => {
                    let safe = trusted && meta.st_uid == owner.0 && meta.st_mode & 0o022 == 0;
                    queue.push_back((subdir.join(name), depth + 1, safe));
                }
                FileType::Directory => report.truncated_by_limit = true,
                FileType::RegularFile => {
                    let Some((kind, live)) = name.to_str().and_then(detect_pac_kind_and_live_name)
                    else {
                        continue;
                    };
                    let pac = subdir.join(name);
                    let live = subdir.join(live);
                    let pac_path = etc_root.join(&pac);
                    let live_path = etc_root.join(&live);
                    let relative_pac_path =
                        sanitize_display_path(&pac.to_string_lossy(), MAX_DISPLAY_PATH_CHARS);
                    let relative_live_path =
                        sanitize_display_path(&live.to_string_lossy(), MAX_DISPLAY_PATH_CHARS);
                    // Never open or even inspect the protected file's counterpart.
                    let access = if is_protected_pac_path(etc_root, &pac_path)
                        || is_protected_pac_path(etc_root, &live_path)
                    {
                        PacFileAccess::Protected
                    } else if !trusted
                        || !public_leaf(&meta, owner)
                        || pac.to_str() != Some(&relative_pac_path)
                        || live.to_str() != Some(&relative_live_path)
                    {
                        PacFileAccess::Unavailable
                    } else if let Some(leaf) = live.file_name() {
                        match statat(&fd, leaf, at) {
                            Ok(live) if public_leaf(&live, owner) => PacFileAccess::Compare,
                            Err(Errno::NOENT) => PacFileAccess::CandidateOnly,
                            _ => PacFileAccess::Unavailable,
                        }
                    } else {
                        PacFileAccess::Unavailable
                    };
                    report.entries.push(PacFileEntry {
                        kind,
                        pac_path,
                        live_path,
                        relative_pac_path,
                        relative_live_path,
                        access,
                    });
                }
                _ => {}
            }
        }
    }
    report.entries.sort_by(|a, b| a.pac_path.cmp(&b.pac_path));
    report
}

/// An access hint based on metadata. The review binds a descriptor and
/// rechecks owner, mode, links and size before exposing any content.
pub(super) fn public_leaf(meta: &Stat, owner: (u32, u32)) -> bool {
    FileType::from_raw_mode(meta.st_mode) == FileType::RegularFile
        && (meta.st_uid, meta.st_gid) == owner
        && meta.st_mode & 0o7777 == 0o644
        && meta.st_nlink == 1
        && (0..=MAX_REVIEW_BYTES as i64).contains(&meta.st_size)
}
