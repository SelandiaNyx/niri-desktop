//! Common guard for single-file user configuration transactions. The domain
//! chooses fixed paths, validates syntax and owns the backup policy. This code
//! pins the directory, verifies owner and link counts, and checks for changes
//! immediately before atomic publication. It never invokes an external tool.

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::fs_safe::{
    atomic_write_after_check, effective_uid, read_string_with_metadata_bounded_strict,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Image {
    pub text: String,
    pub mode: u32,
}

fn denied() -> io::Error {
    io::Error::new(
        ErrorKind::PermissionDenied,
        "untrusted configuration file or directory",
    )
}

pub(crate) fn check_owner(meta: &fs::Metadata) -> io::Result<()> {
    if meta.uid() != effective_uid() || meta.mode() & 0o022 != 0 {
        return Err(denied());
    }
    Ok(())
}

pub(crate) fn open_dir(path: &Path) -> io::Result<File> {
    if !path.is_absolute() {
        return Err(denied());
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    check_owner(&file.metadata()?)?;
    Ok(file)
}

/// Linux flock belongs to the open file description. A concurrently
/// spawned process can retain a copy until exec, even with CLOEXEC. Release
/// explicitly so an immediate undo never races that short-lived duplicate.
pub(crate) struct DirectoryLock(File);

impl DirectoryLock {
    pub fn acquire(dir: File) -> io::Result<Self> {
        dir.try_lock().map_err(io::Error::from)?;
        Ok(Self(dir))
    }
}

impl std::ops::Deref for DirectoryLock {
    type Target = File;
    fn deref(&self) -> &File {
        &self.0
    }
}

impl Drop for DirectoryLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// Only use this path while the associated directory handle is in scope.
pub(crate) fn anchored(dir: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()))
}

pub(crate) fn same_dir(dir: &File, path: &Path) -> io::Result<bool> {
    let a = dir.metadata()?;
    let b = open_dir(path)?.metadata()?;
    Ok(a.dev() == b.dev() && a.ino() == b.ino())
}

impl Image {
    pub fn validate(&self, limit: usize) -> io::Result<()> {
        if self.text.len() > limit || self.mode & !0o755 != 0 || self.mode & 0o400 == 0 {
            return Err(denied());
        }
        Ok(())
    }

    pub fn read(path: &Path, limit: usize) -> io::Result<Option<Self>> {
        match read_string_with_metadata_bounded_strict(path, limit, true) {
            Ok((meta, text)) => {
                check_owner(&meta)?;
                if meta.nlink() != 1 {
                    return Err(denied());
                }
                let image = Self {
                    text,
                    mode: meta.mode() & 0o7777,
                };
                image.validate(limit)?;
                Ok(Some(image))
            }
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }
}

/// Callers must hold their directory lock across both snapshot and update.
/// The filename comes from the domain, never from a deserialized snapshot.
pub(crate) fn replace(
    dir: &File,
    name: &str,
    limit: usize,
    expected: &Option<Image>,
    desired: &Option<Image>,
) -> io::Result<()> {
    replace_guarded(dir, name, limit, expected, desired, || Ok(()))
}

/// Same lock contract as replace. After the temporary sibling has been written and
/// synced, perform the domain's final *read-only*, bounded check. Then compare the
/// target again and publish. A deletion uses the same checks immediately before
/// unlinking. Err cancels publication. fs_safe removes its temporary on this path
/// (best effort on I/O failure). POSIX cannot lock out unrelated, noncooperating
/// writers, so the caller still needs readback and must not blindly retry.
///
/// Guards must not wait for another writer or recursively publish. This scope is
/// per synchronous call stack, never shared between worker threads or persisted.
pub(crate) fn replace_guarded(
    dir: &File,
    name: &str,
    limit: usize,
    expected: &Option<Image>,
    desired: &Option<Image>,
    guard: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    thread_local! {
        static PUBLISHING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    struct Publishing;
    impl Drop for Publishing {
        fn drop(&mut self) {
            PUBLISHING.set(false);
        }
    }
    if PUBLISHING.replace(true) {
        return Err(io::Error::new(
            ErrorKind::WouldBlock,
            "recursive configuration write",
        ));
    }
    let _scope = Publishing;
    if Path::new(name).file_name().is_none_or(|s| s != name) {
        return Err(denied());
    }
    let target = anchored(dir).join(name);
    let check = || {
        check_owner(&dir.metadata()?)?;
        guard()?;
        check_owner(&dir.metadata()?)?;
        if &Image::read(&target, limit)? != expected {
            return Err(io::Error::new(
                ErrorKind::AlreadyExists,
                "configuration changed",
            ));
        }
        Ok(())
    };
    if let Some(image) = desired {
        image.validate(limit)?;
        atomic_write_after_check(
            &target,
            image.text.as_bytes(),
            image.mode,
            true,
            expected.is_none(),
            check,
        )?;
    } else {
        check()?;
        if expected.is_some() {
            fs::remove_file(&target)?;
            let _ = dir.sync_all();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn lock_excludes_other_writers_but_does_not_outlive_transaction() {
        let ws = crate::fs_safe::sockets::SocketWorkspace::new().unwrap();
        let acquire = || DirectoryLock::acquire(open_dir(ws.path()).unwrap());
        let lock = acquire().unwrap();
        let duplicate = lock.try_clone().unwrap();
        assert!(matches!(acquire(),Err(e) if e.kind()==io::ErrorKind::WouldBlock));
        drop(lock);
        let next = acquire().expect("released even with duplicated descriptor");
        drop(duplicate);
        assert!(acquire().is_err());
        drop(next);
        assert!(acquire().is_ok());
    }

    #[test]
    fn guard_runs_after_sync_blocks_reentry_and_failure_removes_temporary_sibling() {
        let ws = crate::fs_safe::sockets::SocketWorkspace::new().unwrap();
        let folder = ws.path().join("owned");
        fs::create_dir(&folder).unwrap();
        let dir = DirectoryLock::acquire(open_dir(&folder).unwrap()).unwrap();
        let original = Some(Image {
            text: "original".into(),
            mode: 0o600,
        });
        let next = Some(Image {
            text: "changed".into(),
            mode: 0o600,
        });
        replace(&dir, "item", 32, &None, &original).unwrap();
        let item = folder.join("item");
        for desired in [&next, &None] {
            let mut calls = 0;
            let error = replace_guarded(&dir, "item", 32, &original, desired, || {
                calls += 1;
                assert_eq!(Image::read(&item, 32)?, original);
                let staged: Vec<_> = fs::read_dir(&folder)?
                    .map(|e| e.unwrap().path())
                    .filter(|p| p != &item)
                    .collect();
                if desired.is_some() {
                    assert_eq!(staged.len(), 1);
                    assert_eq!(Image::read(&staged[0], 32)?, next);
                } else {
                    assert!(staged.is_empty());
                }
                let denied = replace(&dir, "nested", 32, &None, &next).unwrap_err();
                assert_eq!(denied.kind(), ErrorKind::WouldBlock);
                Err(ErrorKind::PermissionDenied.into())
            })
            .unwrap_err();
            assert_eq!(error.kind(), ErrorKind::PermissionDenied);
            assert_eq!(calls, 1);
            assert_eq!(Image::read(&item, 32).unwrap(), original);
            assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
        }
        // Re-validate after the guard. A non-cooperating writer may have raced us.
        let error = replace_guarded(&dir, "item", 32, &original, &next, || {
            fs::write(&item, "external")
        })
        .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(&item).unwrap(), "external");
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
        replace(&dir, "later", 32, &None, &next).unwrap();
    }

    #[test]
    fn parent_swap_hardlinks_and_stale_images_are_detected() {
        let ws = crate::fs_safe::sockets::SocketWorkspace::new().unwrap();
        let path = ws.path().join("owned");
        fs::create_dir(&path).unwrap();
        let dir = open_dir(&path).unwrap();
        let value = Some(Image {
            text: "first".into(),
            mode: 0o600,
        });
        replace(&dir, "config", 32, &None, &value).unwrap();
        assert!(replace(&dir, "../config", 32, &None, &value).is_err());
        assert!(replace(&dir, "config", 32, &None, &value).is_err());
        assert!(
            replace(
                &dir,
                "config",
                32,
                &value,
                &Some(Image {
                    text: "x".into(),
                    mode: 0o666
                })
            )
            .is_err()
        );
        fs::hard_link(path.join("config"), path.join("alias")).unwrap();
        assert!(Image::read(&path.join("config"), 32).is_err());
        fs::remove_file(path.join("alias")).unwrap();
        let old = ws.path().join("moved");
        fs::rename(&path, &old).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(!same_dir(&dir, &path).unwrap());
        fs::write(path.join("config"), "another").unwrap();
        replace(&dir, "config", 32, &value, &None).unwrap();
        assert!(!old.join("config").exists());
        assert_eq!(fs::read_to_string(path.join("config")).unwrap(), "another");
        symlink(&path, ws.path().join("link")).unwrap();
        assert!(open_dir(&ws.path().join("link")).is_err());
    }
}
