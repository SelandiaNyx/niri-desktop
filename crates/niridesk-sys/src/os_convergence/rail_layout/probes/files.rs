//! Read the first bounded line of a declarative file probe. Walk only
//! below a pinned runtime/state/power-supply root. A cached canonical name
//! would let a renamed parent redirect the next open. No external commands,
//! path disclosure, implicit fallback, device activation or symlink traversal.

use super::MAX_CAPSULE_PROBE_BYTES;
use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
use std::{
    fs::{File, OpenOptions},
    io::Read,
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Component, Path, PathBuf},
};

const PIN: OFlags = OFlags::PATH.union(OFlags::CLOEXEC);
const CHILD: ResolveFlags = ResolveFlags::BENEATH
    .union(ResolveFlags::NO_SYMLINKS)
    .union(ResolveFlags::NO_XDEV);

fn pin(root: &Path, relative: &Path) -> Option<File> {
    if !root.is_absolute()
        || root.parent().is_none()
        || root.components().any(|part| part == Component::ParentDir)
        || relative.as_os_str().is_empty()
    {
        return None;
    }
    let dir = File::from(
        openat2(
            CWD,
            root,
            PIN | OFlags::DIRECTORY,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS,
        )
        .ok()?,
    );
    let owner = if root == Path::new("/sys/class/power_supply") {
        0
    } else {
        crate::fs_safe::effective_uid()
    };
    let metadata = dir.metadata().ok()?;
    if metadata.uid() != owner || metadata.mode() & 0o022 != 0 {
        return None;
    }
    // Inspect the leaf with O_PATH first. Opening a FIFO or device merely to
    // find its type can block or run a driver callback even with O_NONBLOCK.
    let entry = File::from(openat2(&dir, relative, PIN, Mode::empty(), CHILD).ok()?);
    let meta = entry.metadata().ok()?;
    if !meta.is_file() || meta.uid() != owner || meta.nlink() != 1 {
        return None;
    }
    // The proc path names this process's still-open descriptor. Never reopen
    // the user path, even if reading via procfs is restricted.
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(format!("/proc/self/fd/{}", entry.as_raw_fd()))
        .ok()?;
    let opened = file.metadata().ok()?;
    (opened.is_file()
        && opened.nlink() == 1
        && (opened.dev(), opened.ino()) == (meta.dev(), meta.ino()))
        .then_some(file)
}

pub(super) fn read(raw: &str, roots: &[PathBuf]) -> Option<String> {
    let path = Path::new(raw);
    if raw.len() > 256
        || crate::passkey::has_control_or_bidi(raw)
        || !path.is_absolute()
        || path.components().any(|p| p == Component::ParentDir)
    {
        return None;
    }
    let file = roots
        .iter()
        .find_map(|root| pin(root, path.strip_prefix(root).ok()?))?;
    let mut bytes = Vec::with_capacity(MAX_CAPSULE_PROBE_BYTES);
    file.take(MAX_CAPSULE_PROBE_BYTES as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    String::from_utf8_lossy(&bytes)
        .lines()
        .map(str::trim)
        .find(|s| !s.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs_safe::sockets::SocketWorkspace;
    use std::{fs, os::unix::fs::symlink};
    #[test]
    fn reads_only_an_unaliased_regular_file_beneath_the_allowlist() {
        let root = SocketWorkspace::new().unwrap();
        let safe = root.join("safe");
        let sub = safe.join("sub");
        fs::create_dir_all(&sub).unwrap();
        let path = sub.join("status.txt");
        fs::write(&path, "  ok  \nsecond\n").unwrap();
        let get = |p: &Path| read(p.to_str().unwrap(), std::slice::from_ref(&safe));
        assert_eq!(get(&path).as_deref(), Some("ok"));
        assert_eq!(get(&sub), None);
        symlink(&path, safe.join("shortcut")).unwrap();
        symlink(&sub, safe.join("alias")).unwrap();
        assert_eq!(get(&safe.join("shortcut")), None);
        assert_eq!(get(&safe.join("alias/status.txt")), None);
        assert_eq!(get(&safe.join("sub/../sub/status.txt")), None);
        fs::hard_link(&path, root.join("elsewhere")).unwrap();
        assert_eq!(get(&path), None);
        assert_eq!(get(&root.join("elsewhere")), None);
        assert_eq!(read("/etc/passwd", &[PathBuf::from("/")]), None);
    }

    #[test]
    fn descriptor_does_not_follow_a_replaced_parent_and_never_reads_past_the_cap() {
        let root = SocketWorkspace::new().unwrap();
        let safe = root.join("safe");
        let sub = safe.join("sub");
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join("status"), "original").unwrap();
        let mut pinned = pin(&safe, Path::new("sub/status")).unwrap();
        fs::rename(&sub, root.join("previous")).unwrap();
        fs::create_dir(&sub).unwrap();
        let path = sub.join("status");
        fs::write(&path, "a".repeat(1024)).unwrap();
        let mut original = String::new();
        pinned.read_to_string(&mut original).unwrap();
        assert_eq!(original, "original");
        assert_eq!(
            read(path.to_str().unwrap(), &[safe]).unwrap().len(),
            MAX_CAPSULE_PROBE_BYTES
        );
    }
}
