//! Publish a validated single-file edit relative to a pinned, locked parent.
//! The original inode is kept until the new bytes and the application receipt
//! have both been verified. Failure to prove ownership after a concurrent edit
//! preserves the disputed files and reports an error instead of deleting data.

use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, ErrorKind, Seek, Write};

use rustix::fs::{AtFlags, Mode, OFlags, RenameFlags, fchmod, openat, renameat_with, unlinkat};
use rustix::rand::{GetRandomFlags, getrandom};

use super::{Directory, Lock, Snapshot, basename, changed, denied};

pub(super) fn scratch_name() -> io::Result<String> {
    random_name(".niridesk-edit")
}

pub(super) fn random_name(label: &str) -> io::Result<String> {
    let mut bytes = [0u8; 16];
    if getrandom(&mut bytes[..], GetRandomFlags::empty())? != bytes.len() {
        return Err(io::Error::from(ErrorKind::UnexpectedEof));
    }
    Ok(format!("{label}-{:032x}", u128::from_le_bytes(bytes)))
}

fn unresolved() -> io::Error {
    io::Error::other(
        "concurrent edit or sync failure during publication, inspect the file and backup",
    )
}

impl Directory {
    fn stage(&self, name: &OsStr, data: &[u8], mode: u32) -> io::Result<Snapshot> {
        if mode & !0o755 != 0 || mode & 0o400 == 0 {
            return Err(denied());
        }
        let flags =
            OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let mut file: File = openat(&self.file, name, flags, Mode::from_raw_mode(0o600))?.into();
        let result = (|| {
            file.write_all(data)?;
            fchmod(&file, Mode::from_raw_mode(mode))?;
            file.sync_all()?;
            file.rewind()?;
            let image = Snapshot::read(&file, self.uid, data.len())?;
            if image.data != data || image.stamp.mode != mode {
                return Err(changed());
            }
            Ok(image)
        })();
        if result.is_err() {
            let _ = unlinkat(&self.file, name, AtFlags::empty());
        }
        result
    }

    fn rename(&self, from: &OsStr, to: &OsStr, flags: RenameFlags) -> io::Result<()> {
        renameat_with(&self.file, from, &self.file, to, flags).map_err(Into::into)
    }

    /// Publish a new private file without ever opening the live name for
    /// data access. Closing an ordinary descriptor on a live SQLite file
    /// can release process-wide POSIX locks held by another connection.
    /// Prepare, sync and close the sibling *before* exposing it. A racing
    /// creator wins without being read, truncated or silently replaced.
    pub fn create_private(&self, name: &OsStr, data: &[u8]) -> io::Result<()> {
        self.create_tracked(name, data).map(|_| ())
    }

    // The pre-rename identity lets a stage distinguish its own input from
    // an identical concurrent replacement without reopening the live file.
    pub(super) fn create_tracked(&self, name: &OsStr, data: &[u8]) -> io::Result<super::Stamp> {
        basename(name)?;
        self.require_private()?;
        let temp = scratch_name()?;
        let scratch = OsStr::new(&temp);
        let staged = self.stage(scratch, data, 0o600)?;
        let publish = self
            .verify()
            .and_then(|()| self.rename(scratch, name, RenameFlags::NOREPLACE));
        if let Err(error) = publish {
            let _ = unlinkat(&self.file, scratch, AtFlags::empty());
            return Err(error);
        }
        self.file.sync_all()?;
        self.verify()?;
        Ok(staged.stamp)
    }

    /// Publish a completed private sibling prepared by a streaming writer
    /// (for example SQLite online backup). The external writer must already
    /// be closed. Check the exact inode before the no-replace rename and
    /// never discard a pre-existing destination, even on publication error.
    pub fn publish_private_sibling(
        &self,
        staged: &OsStr,
        name: &OsStr,
        identity: (u64, u64),
    ) -> io::Result<()> {
        basename(name)?;
        basename(staged)?;
        self.require_private()?;
        let check = |path: &OsStr| -> io::Result<()> {
            let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let file = File::from(openat(&self.file, path, flags, Mode::empty())?);
            let meta = super::Stamp::of(&file.metadata()?, self.uid)?;
            if (meta.dev, meta.ino) != identity || meta.mode != 0o600 {
                return Err(changed());
            }
            Ok(())
        };
        self.verify()?;
        check(staged)?;
        self.rename(staged, name, RenameFlags::NOREPLACE)?;
        self.file.sync_all()?;
        self.verify()?;
        check(name)
    }

    /// A create-only transaction has no authority to inspect a competing
    /// writer's contents. Perform the same metadata-only absence check for
    /// vacated names during delete, rollback and receipt verification.
    fn observe(
        &self,
        name: &OsStr,
        expected: Option<&Snapshot>,
        limit: usize,
    ) -> io::Result<Option<Snapshot>> {
        if expected.is_some() {
            self.read(name, limit)
        } else {
            self.require_absent(name)?;
            Ok(None)
        }
    }

    fn matches_moved(
        &self,
        name: &OsStr,
        expected: Option<&Snapshot>,
        limit: usize,
    ) -> io::Result<bool> {
        match (self.observe(name, expected, limit)?, expected) {
            (None, None) => Ok(true),
            (Some(actual), Some(previous)) => Ok(actual.same_after_move(previous)),
            _ => Ok(false),
        }
    }
}

impl Lock<'_> {
    /// Use no-replace for first creation and for removal to a unique hidden
    /// sibling. Use exchange for updates so a racing editor's replacement
    /// remains recoverable even in the final check-to-rename interval.
    /// The receipt callback must be synchronous and must not touch the target.
    pub fn replace(
        &self,
        name: &OsStr,
        limit: usize,
        expected: Option<&Snapshot>,
        desired: Option<(&[u8], u32)>,
        commit: impl FnOnce(Option<&Snapshot>) -> io::Result<()>,
    ) -> io::Result<Option<Snapshot>> {
        self.replace_checked(name, limit, expected, desired, || {}, commit)
    }

    pub(super) fn replace_checked(
        &self,
        name: &OsStr,
        limit: usize,
        expected: Option<&Snapshot>,
        desired: Option<(&[u8], u32)>,
        at_rename: impl FnOnce(),
        commit: impl FnOnce(Option<&Snapshot>) -> io::Result<()>,
    ) -> io::Result<Option<Snapshot>> {
        basename(name)?;
        let dir = self.0;
        let scratch = scratch_name()?;
        let tmp = OsStr::new(&scratch);
        if desired.is_none() && expected.is_none() || name == tmp {
            return Err(io::Error::from(ErrorKind::InvalidInput));
        }
        if desired.is_some_and(|(bytes, _)| bytes.len() > limit) {
            return Err(io::Error::from(ErrorKind::FileTooLarge));
        }
        let prepared = desired
            .map(|(data, mode)| dir.stage(tmp, data, mode))
            .transpose()?;
        let staged = prepared.as_ref();
        let exchange = expected.is_some() && staged.is_some();
        let preflight = (|| {
            if let (Some(a), Some(b)) = (expected, staged)
                && a.stamp.gid != b.stamp.gid
            {
                return Err(denied());
            }
            dir.verify()?;
            if dir.observe(name, expected, limit)?.as_ref() != expected
                || dir.observe(tmp, staged, limit)?.as_ref() != staged
            {
                return Err(changed());
            }
            // Tests inject a real writer exactly here. Production performs no
            // work in this interval other than issuing renameat2.
            at_rename();
            if exchange {
                dir.rename(tmp, name, RenameFlags::EXCHANGE)
            } else if staged.is_some() {
                dir.rename(tmp, name, RenameFlags::NOREPLACE)
            } else {
                dir.rename(name, tmp, RenameFlags::NOREPLACE)
            }
        })();
        if let Err(err) = preflight {
            if staged.is_some() && dir.read(tmp, limit).is_ok_and(|s| s.as_ref() == staged) {
                let _ = unlinkat(&dir.file, tmp, AtFlags::empty());
            }
            return Err(err);
        }

        // Check the displaced inode as well as the destination. A normal
        // rename alone cannot detect loss of a non-cooperating writer.
        let readback = (|| {
            dir.file.sync_all()?;
            dir.verify()?;
            if !dir.matches_moved(tmp, expected, limit)? {
                return Err(changed());
            }
            let installed = dir.observe(name, staged, limit)?;
            let matches = match (&installed, staged) {
                (None, None) => true,
                (Some(a), Some(b)) => a.same_after_move(b),
                _ => false,
            };
            if !matches {
                return Err(changed());
            }
            commit(installed.as_ref())?;
            Ok(installed)
        })();

        let installed = match readback {
            Ok(image) => image,
            Err(err) => {
                // Never undo on top of a third writer. A disputed original
                // remains at the sibling name in that exceptional case.
                if !dir.matches_moved(name, staged, limit).unwrap_or(false) {
                    return Err(unresolved());
                }
                let restored = if exchange {
                    dir.rename(tmp, name, RenameFlags::EXCHANGE)
                } else if staged.is_some() {
                    dir.rename(name, tmp, RenameFlags::NOREPLACE)
                } else {
                    dir.rename(tmp, name, RenameFlags::NOREPLACE)
                };
                restored.map_err(|_| unresolved())?;
                if staged.is_some() && dir.matches_moved(tmp, staged, limit).unwrap_or(false) {
                    unlinkat(&dir.file, tmp, AtFlags::empty())?;
                }
                dir.file.sync_all()?;
                return Err(err);
            }
        };
        // Receipt publication can involve fsync. Recheck after that delay
        // in case an editor still held the original inode open for writing.
        if !dir.matches_moved(tmp, expected, limit)?
            || dir.observe(name, installed.as_ref(), limit)? != installed
        {
            return Err(unresolved());
        }
        if expected.is_some() {
            unlinkat(&dir.file, tmp, AtFlags::empty())?;
            dir.file.sync_all()?;
        }
        Ok(installed)
    }
}
