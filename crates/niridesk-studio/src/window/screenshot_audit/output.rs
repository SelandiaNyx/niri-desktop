//! Bounded private PNG collection. Directory access and publication run on a GIO worker.
//! The chosen directory stays pinned across capture. Existing names are never replaced.

use std::ffi::OsStr;
use std::io::{self, ErrorKind};
use std::path::Path;

use niridesk_sys::fs_safe::{
    effective_uid,
    transaction::{Directory, Snapshot},
};

use super::manifest::{Step, steps};

const FRAME_LIMIT: usize = 16 * 1024 * 1024;
const TOTAL_LIMIT: usize = 64 * 1024 * 1024;
const HEADER: &[u8] = b"\x89PNG\r\n\x1a\n";

pub(super) struct Gallery {
    directory: Directory,
    frames: Vec<Vec<u8>>,
    bytes: usize,
}

// Never chmod an existing directory or follow symlinks, including in parents.
// Requiring an owned, non-shared ancestor avoids creating under a public temp path.
fn destination(path: &Path) -> io::Result<Directory> {
    if path.as_os_str().is_empty()
        || path
            .components()
            .any(|p| p == std::path::Component::ParentDir)
    {
        return Err(ErrorKind::InvalidInput.into());
    }
    let path = std::path::absolute(path)?;
    let mut missing = Vec::new();
    let mut current = path.as_path();
    let mut dir = loop {
        match Directory::open(current, effective_uid()) {
            Ok(dir) => break dir,
            Err(err) if err.kind() == ErrorKind::NotFound => {
                missing.push(current.file_name().ok_or(ErrorKind::InvalidInput)?);
                current = current.parent().ok_or(ErrorKind::InvalidInput)?;
            }
            Err(err) => return Err(err),
        }
    };
    for name in missing.into_iter().rev() {
        dir = dir.child(name, true, true)?;
    }
    dir.verify()?;
    Ok(dir)
}

impl Gallery {
    pub(super) fn open(path: &Path) -> io::Result<Self> {
        let directory = destination(path)?;
        let gallery = Self {
            directory,
            frames: Vec::new(),
            bytes: 0,
        };
        gallery.require_available()?;
        Ok(gallery)
    }

    fn require_available(&self) -> io::Result<()> {
        self.directory.verify()?;
        for step in steps() {
            self.directory.require_absent(OsStr::new(step.name))?;
        }
        Ok(())
    }

    pub(super) fn collect(&mut self, step: Step, png: &[u8]) -> io::Result<()> {
        let size = self
            .bytes
            .checked_add(png.len())
            .ok_or(ErrorKind::InvalidData)?;
        if png.len() > FRAME_LIMIT
            || size > TOTAL_LIMIT
            || !png.starts_with(HEADER)
            || steps().nth(self.frames.len()).map(|s| s.name) != Some(step.name)
            || self.frames.iter().any(|saved| saved == png)
        {
            return Err(ErrorKind::InvalidData.into());
        }
        self.frames.push(png.to_vec());
        self.bytes = size;
        Ok(())
    }

    pub(super) fn publish(self) -> io::Result<()> {
        if self.frames.len() != steps().count() {
            return Err(ErrorKind::InvalidData.into());
        }
        let lock = self.directory.lock()?;
        self.require_available()?;
        let mut created: Vec<(&OsStr, Snapshot)> = Vec::new();
        for (step, data) in steps().zip(self.frames) {
            let name = OsStr::new(step.name);
            let result = lock.replace(name, FRAME_LIMIT, None, Some((&data, 0o600)), |_| Ok(()));
            if let Ok(Some(snapshot)) = result {
                created.push((name, snapshot));
                continue;
            }
            // A writer that appeared after preflight wins. Undo only the
            // exact files we published, never a file edited behind our back.
            for (prior, snapshot) in created.iter().rev() {
                let _ = lock.replace(prior, FRAME_LIMIT, Some(snapshot), None, |_| Ok(()));
            }
            return Err(result
                .err()
                .unwrap_or_else(|| ErrorKind::InvalidData.into()));
        }
        self.directory.verify()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_sys::fs_safe::sockets::SocketWorkspace;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    // No GDK dependency here. The graphical integration test separately
    // decodes real output and verifies its dimensions and per-page identity.
    fn collection(root: &Path) -> Gallery {
        let mut gallery = Gallery::open(root).unwrap();
        for (i, step) in steps().enumerate() {
            let mut bytes = HEADER.to_vec();
            bytes.push(i as u8);
            gallery.collect(step, &bytes).unwrap();
        }
        gallery
    }

    #[test]
    fn export_creates_private_directories_and_files_without_overwriting() {
        let temp = SocketWorkspace::new().unwrap();
        let folder = temp.path().join(r#"a & %'\$"#).join("gallery");
        collection(&folder).publish().unwrap();
        assert_eq!(
            fs::metadata(&folder).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(fs::read_dir(&folder).unwrap().count(), steps().count());
        for step in steps() {
            let file = folder.join(step.name);
            assert_eq!(
                fs::metadata(file).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        assert!(Gallery::open(&folder).is_err());
    }

    #[test]
    fn refuse_incomplete_duplicate_or_unordered_batches_before_publication() {
        let temp = SocketWorkspace::new().unwrap();
        let mut gallery = Gallery::open(temp.path()).unwrap();
        let mut pages = steps();
        let first = pages.next().unwrap();
        let second = pages.next().unwrap();
        assert!(gallery.collect(second, HEADER).is_err());
        assert!(gallery.collect(first, b"invalid").is_err());
        gallery.collect(first, HEADER).unwrap();
        assert!(gallery.collect(second, HEADER).is_err());
        assert!(gallery.publish().is_err());
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);
    }

    #[test]
    fn reject_parent_links_and_replaced_destination() {
        let temp = SocketWorkspace::new().unwrap();
        let folder = temp.path().join("out");
        let batch = collection(&folder);
        let alias = temp.path().join("link");
        symlink(&folder, &alias).unwrap();
        assert!(Gallery::open(&alias.join("child")).is_err());
        assert!(Gallery::open(&folder.join("../other")).is_err());
        let moved = temp.path().join("old");
        fs::rename(&folder, &moved).unwrap();
        fs::create_dir(&folder).unwrap();
        assert!(batch.publish().is_err());
        assert_eq!(fs::read_dir(folder).unwrap().count(), 0);
        assert_eq!(fs::read_dir(moved).unwrap().count(), 0);
    }

    #[test]
    fn late_conflicts_leave_the_writer_and_sibling_files_untouched() {
        let temp = SocketWorkspace::new().unwrap();
        let root = temp.path();
        let untouched = root.join("other");
        fs::write(&untouched, "keep").unwrap();
        let batch = collection(root);
        let name = root.join(steps().last().unwrap().name);
        symlink(&untouched, &name).unwrap();
        assert!(batch.publish().is_err());
        assert!(Gallery::open(root).is_err());
        assert_eq!(fs::read_dir(root).unwrap().count(), 2);
        assert_eq!(fs::read_to_string(untouched).unwrap(), "keep");
        assert!(name.is_symlink());
    }
}
