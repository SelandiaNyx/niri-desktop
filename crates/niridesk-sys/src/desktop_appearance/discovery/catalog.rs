//! Anchor each XDG icon tree before enumerating it. Relative aliases are
//! common, but an index must never cause reads of a device, unrelated file
//! reached through a symlink, or a mount below the selected icon root.

use super::MAX_ICON_SCAN_ENTRIES_PER_DIR;
use rustix::fs::{CWD, Dir, Mode, OFlags, ResolveFlags, openat2};
use std::{
    fs::File,
    io::Read,
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Component, Path},
};

const LIMIT: u64 = 512 * 1024;
pub(super) struct Catalog(File);
impl Catalog {
    pub fn open(root: &Path) -> Option<Self> {
        if !root.is_absolute() || root.components().any(|item| item == Component::ParentDir) {
            return None;
        }
        let fd = openat2(
            CWD,
            root,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS,
        )
        .ok()?;
        Some(Self(fd.into()))
    }
    pub fn entries(&self) -> Vec<String> {
        let Ok(entries) = Dir::read_from(&self.0) else {
            return Vec::new();
        };
        entries
            .take(MAX_ICON_SCAN_ENTRIES_PER_DIR + 2)
            .flatten()
            .filter_map(|item| item.file_name().to_str().ok().map(str::to_owned))
            .filter(|s| s != "." && s != "..")
            .take(MAX_ICON_SCAN_ENTRIES_PER_DIR)
            .collect()
    }
    fn pin(&self, name: &Path) -> Option<File> {
        Some(
            openat2(
                &self.0,
                name,
                OFlags::PATH | OFlags::CLOEXEC,
                Mode::empty(),
                ResolveFlags::BENEATH | ResolveFlags::NO_MAGICLINKS | ResolveFlags::NO_XDEV,
            )
            .ok()?
            .into(),
        )
    }
    pub fn cursors(&self, id: &str) -> bool {
        self.pin(&Path::new(id).join("cursors"))
            .and_then(|f| f.metadata().ok())
            .is_some_and(|m| m.is_dir())
    }
    pub fn index(&self, id: &str) -> Option<String> {
        let pin = self.pin(&Path::new(id).join("index.theme"))?;
        let meta = pin.metadata().ok()?;
        if !meta.is_file() || meta.len() == 0 || meta.len() > LIMIT {
            return None;
        }
        // Opening the pinned inode via procfs prevents an ordinary file
        // from becoming a special file between stat and the actual open.
        let file = File::options()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
            .open(format!("/proc/self/fd/{}", pin.as_raw_fd()))
            .ok()?;
        let mut data = String::new();
        (&file).take(LIMIT + 1).read_to_string(&mut data).ok()?;
        let end = file.metadata().ok()?;
        if meta.len() != data.len() as u64
            || meta.dev() != end.dev()
            || meta.ino() != end.ino()
            || meta.ctime() != end.ctime()
            || meta.ctime_nsec() != end.ctime_nsec()
        {
            return None;
        }
        Some(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};
    #[test]
    fn catalog_aliases_are_usable_only_inside_the_pinned_root() {
        let root = crate::fs_safe::sockets::SocketWorkspace::new().unwrap();
        let icons = root.join("icons");
        fs::create_dir_all(icons.join("base/cursors")).unwrap();
        fs::write(icons.join("base/index.theme"), "valid").unwrap();
        symlink("base", icons.join("alias")).unwrap();
        symlink("../outside", icons.join("escape")).unwrap();
        fs::create_dir_all(root.join("outside/cursors")).unwrap();
        fs::write(root.join("outside/index.theme"), "outside").unwrap();
        let tree = Catalog::open(&icons).unwrap();
        assert_eq!(tree.index("alias").as_deref(), Some("valid"));
        assert!(tree.cursors("alias"));
        assert!(tree.index("escape").is_none() && !tree.cursors("escape"));
        assert!(tree.index("../outside").is_none());
        assert!(Catalog::open(&icons.join("alias")).is_none());
        fs::rename(&icons, root.join("old")).unwrap();
        fs::create_dir_all(icons.join("base")).unwrap();
        fs::write(icons.join("base/index.theme"), "other").unwrap();
        assert_eq!(tree.index("base").as_deref(), Some("valid"));
    }
}
