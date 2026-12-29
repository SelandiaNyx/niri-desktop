//! Read one expressly requested pair as the current user. No process, helper,
//! backup or elevated fallback. First pin *both* metadata records; neither
//! file may be opened for content if either one is protected or unsafe.
//! A full second comparison including inode, versions, bytes and parent
//! identity is required immediately before submitting reviewed text.

use std::os::fd::OwnedFd;
use std::path::Path;

use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, Stat, fstat, openat2};
use rustix::io::Errno;

use super::{
    ETC_ROOT_PATH, MAX_REVIEW_BYTES, MAX_REVIEW_LINES, PacFileAccess, PacFileEntry, PacReviewError,
    sanitize::sanitize_diff_text, scanner::public_leaf, validate::names,
};
use crate::fs_safe::transaction::{Directory, Stamp};

type Identity = (u64, u64);
type Owner = (u32, u32);

struct Checked {
    parent: Directory,
    live: Option<Stat>,
    candidate: Stat,
}

fn metadata(root: &Path, pac: &Path, live: &Path) -> Option<Checked> {
    // A fixture may use its own UID, but can never become a SystemTarget.
    // Production callers always supply exactly /etc, pinned to root:root.
    let base = openat2(
        CWD,
        root,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )
    .ok()?;
    let owner = if root == Path::new(ETC_ROOT_PATH) {
        (0, 0)
    } else {
        let stat = fstat(&base).ok()?;
        (stat.st_uid, stat.st_gid)
    };
    let candidate = pin(&base, pac.strip_prefix(root).ok()?, owner)??;
    let live = pin(&base, live.strip_prefix(root).ok()?, owner)?;
    if live
        .as_ref()
        .is_some_and(|m| (m.st_dev, m.st_ino) == (candidate.st_dev, candidate.st_ino))
    {
        return None;
    }
    // Only descend once both metadata queries have refused mount aliases.
    let mut parent = Directory::open(root, owner.0).ok()?;
    for dir in pac.parent()?.strip_prefix(root).ok()?.components() {
        parent = parent.child(dir.as_os_str(), false, false).ok()?;
    }
    parent.verify().ok()?;
    Some(Checked {
        parent,
        live,
        candidate,
    })
}

/// O_PATH performs no content read, including on a FIFO or device. Require a
/// public single-link regular file on the same mount, not even a bind alias.
fn pin(base: &OwnedFd, relative: &Path, owner: Owner) -> Option<Option<Stat>> {
    let flags = ResolveFlags::NO_XDEV | ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS;
    let leaf = match openat2(
        base,
        relative,
        OFlags::PATH | OFlags::CLOEXEC,
        Mode::empty(),
        flags,
    ) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return Some(None),
        Err(_) => return None,
    };
    let stat = fstat(leaf).ok()?;
    public_leaf(&stat, owner).then_some(Some(stat))
}

pub(super) fn validate_metadata(root: &Path, pac: &Path, live: &Path) -> Option<()> {
    metadata(root, pac, live).map(drop)
}

#[derive(PartialEq, Eq)]
struct File {
    text: String,
    stamp: Stamp,
}

#[derive(PartialEq, Eq)]
pub(super) struct Pair {
    parent: Identity,
    live: Option<File>,
    candidate: File,
}

impl Pair {
    pub(super) fn live(&self) -> Option<&str> {
        self.live.as_ref().map(|f| f.text.as_str())
    }
    pub(super) fn candidate(&self) -> &str {
        &self.candidate.text
    }

    pub(super) fn read(root: &Path, entry: &PacFileEntry) -> Result<Self, PacReviewError> {
        use PacReviewError::{Changed, Unavailable};
        let (pac, live) = names(root, &entry.pac_path, Some(entry.kind)).ok_or(Unavailable)?;
        if entry.live_path.as_os_str() != live.as_os_str()
            || pac.strip_prefix(root).ok().and_then(Path::to_str) != Some(&entry.relative_pac_path)
            || live.strip_prefix(root).ok().and_then(Path::to_str)
                != Some(&entry.relative_live_path)
        {
            return Err(Unavailable);
        }
        let checked = metadata(root, &pac, &live).ok_or(Unavailable)?;
        let expected = if checked.live.is_some() {
            PacFileAccess::Compare
        } else {
            PacFileAccess::CandidateOnly
        };
        if entry.access != expected {
            return Err(Changed);
        }
        let dir = &checked.parent;
        let parent = dir.identity().map_err(|_| Unavailable)?;
        let candidate = read_file(dir, &pac, &checked.candidate)?;
        let current = checked
            .live
            .as_ref()
            .map(|stat| read_file(dir, &live, stat))
            .transpose()?;
        dir.verify().map_err(|_| Changed)?;
        // Don't present a torn pair if the package manager replaced its
        // candidate or created a missing live file while we read the other one.
        let after = metadata(root, &pac, &live).ok_or(Changed)?;
        if after.parent.identity().ok() != Some(parent)
            || !same(&candidate.stamp, &after.candidate)
            || !match (&current, &after.live) {
                (Some(old), Some(now)) => same(&old.stamp, now),
                (None, None) => true,
                _ => false,
            }
        {
            return Err(Changed);
        }
        Ok(Self {
            parent,
            live: current,
            candidate,
        })
    }
}

fn same(stamp: &Stamp, m: &Stat) -> bool {
    (stamp.dev, stamp.ino, stamp.mode, stamp.uid, stamp.gid)
        == (m.st_dev, m.st_ino, m.st_mode & 0o7777, m.st_uid, m.st_gid)
        && stamp.mtime == (m.st_mtime, m.st_mtime_nsec as i64)
        && stamp.ctime == (m.st_ctime, m.st_ctime_nsec as i64)
}

fn read_file(dir: &Directory, path: &Path, stat: &Stat) -> Result<File, PacReviewError> {
    use PacReviewError::{Changed, Unavailable, UnsupportedText};
    let name = path.file_name().ok_or(Unavailable)?;
    let image = dir
        .read(name, MAX_REVIEW_BYTES)
        .map_err(|_| Unavailable)?
        .ok_or(Changed)?;
    if !same(&image.stamp, stat) {
        return Err(Changed);
    }
    let text = String::from_utf8(image.data).map_err(|_| UnsupportedText)?;
    // The bytes a person sees are the bytes the helper would receive.
    // No replacement characters, hidden direction marks or clipped diffs.
    if text.lines().count() > MAX_REVIEW_LINES
        || text.lines().any(|line| line.len() > 4096)
        || sanitize_diff_text(&text) != text
    {
        return Err(UnsupportedText);
    }
    // An ordinary system file can still contain manually added access
    // credentials. Do not render a partial diff or store a redacted version
    // for a later privileged write. Both panes must describe exact bytes.
    let package = path
        .file_name()
        .and_then(|v| v.to_str())
        .is_some_and(|name| {
            matches!(
                name.trim_end_matches(".pacnew")
                    .trim_end_matches(".pacsave"),
                "pacman.conf" | "mirrorlist"
            )
        })
        || path.components().any(|c| c.as_os_str() == "pacman.d");
    let private = if package {
        niridesk_config::privacy::has_private_package_fields(&text)
    } else {
        niridesk_config::privacy::has_private_fields(&text)
    };
    if private {
        return Err(PacReviewError::ProtectedContent);
    }
    Ok(File {
        text,
        stamp: image.stamp,
    })
}
