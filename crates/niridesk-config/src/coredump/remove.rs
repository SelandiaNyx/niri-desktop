//! One-file retirement under a pinned, administrator-owned directory.
//! Linux unlinkat has no expected-inode parameter. Move the reviewed entry
//! to a unique name first, then compare the held fd and the moved inode.
//! If a replacement raced the move, put it back without overwriting a newer
//! entry. No wildcard, recursive deletion or cleanup of other users' records.

use std::fs::File;
use std::io;
use std::os::unix::fs::MetadataExt;

use rustix::fs::{AtFlags, Mode, OFlags, RenameFlags, openat, renameat_with, statat, unlinkat};
use rustix::io::Errno;

use super::{Opened, Store, changed, check_dir, identify, parse, proof, stamp};

pub(super) fn absent(dir: &File, name: &str) -> io::Result<()> {
    match statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Err(Errno::NOENT) => Ok(()),
        Ok(_) => Err(changed()),
        Err(e) => Err(e.into()),
    }
}

impl Store {
    fn check_moved(&self, opened: &Opened, staged: &str) -> io::Result<()> {
        let moved = File::from(openat(
            &self.dir,
            staged,
            OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?);
        let actual = stamp(&moved.metadata()?, self.owner)?;
        if stamp(&opened.file.metadata()?, self.owner)? != actual {
            return Err(changed());
        }
        // renameat2 changes ctime. Do not excuse another inode or any other
        // metadata difference. Re-read all safety attributes on the held fd.
        let mut expected = actual;
        expected.ctime = opened.stamp.ctime;
        if expected != opened.stamp {
            return Err(changed());
        }
        let stable = stamp(&moved.metadata()?, self.owner)?;
        expected.ctime = stable.ctime;
        if stable != expected {
            return Err(changed());
        }
        let name = &opened.entry.filename;
        let parsed = parse(name).ok_or_else(changed)?;
        let verified = identify(
            &opened.file,
            name,
            &parsed,
            check_dir(&self.dir, self.owner)?,
            self.owner,
            &stable,
        )?;
        if verified.comm != opened.entry.comm || verified.signal != opened.entry.signal {
            return Err(changed());
        }
        absent(&self.dir, name)
    }

    pub(super) fn remove(
        &self,
        candidate: Opened,
        verify_parent: impl Fn() -> io::Result<()>,
    ) -> io::Result<()> {
        let original = &candidate.entry.filename;
        let staged = format!(".niridesk-crash-{}", proof::new_nonce()?);
        let move_once = |from: &str, to: &str| {
            renameat_with(&self.dir, from, &self.dir, to, RenameFlags::NOREPLACE)
        };
        if self.inspect(original)?.entry != candidate.entry {
            return Err(changed());
        }
        verify_parent()?;
        move_once(original, &staged)?;
        let checked = verify_parent()
            .and_then(|_| self.check_moved(&candidate, &staged))
            .and_then(|_| unlinkat(&self.dir, &staged, AtFlags::empty()).map_err(io::Error::from));
        if let Err(error) = checked {
            // A second collision leaves the quarantined item intact. Report
            // the conflict without inventing success or retrying a deletion.
            // Failure to put it back is an uncertain outcome. Keep the
            // private image rather than overwriting a new arrival.
            move_once(&staged, original).map_err(|_| io::Error::other("quarantined"))?;
            self.dir.sync_all()?;
            return Err(error);
        }
        self.dir.sync_all()?;
        verify_parent()?;
        if candidate.file.metadata()?.nlink() != 0 {
            return Err(changed());
        }
        absent(&self.dir, &staged)?;
        absent(&self.dir, original)
    }
}
