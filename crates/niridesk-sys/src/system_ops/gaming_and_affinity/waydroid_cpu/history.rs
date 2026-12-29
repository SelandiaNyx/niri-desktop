//! Runtime-only undo journal per Waydroid target. The unprivileged worker
//! snapshots before pkexec, retains the last undo across cancelled prompts and
//! publishes only after readback. Neither the path nor file is trusted by root.
//! Entries contain boot/guest/task identity, never a command or config path.

use super::{Change, Error, Reason, Snapshot, Target};
use crate::{
    db::sha256_hex,
    fs_safe,
    managed_file::{self, DirectoryLock, Image, anchored, open_dir},
};
use std::{
    io,
    path::{Path, PathBuf},
};

const LIMIT: usize = 100 * 1024;

struct Slot {
    current: PathBuf,
    pending: PathBuf,
}

fn private_dir() -> Result<PathBuf, Error> {
    fs_safe::private_runtime_or_temp_dir("waydroid-cpu").map_err(|_| Error::History)
}

impl Slot {
    fn at(dir: &Path, target: &Target) -> Self {
        let stem = sha256_hex(target.name().as_bytes());
        Self {
            current: dir.join(format!("{stem}.undo")),
            pending: dir.join(format!("{stem}.pending")),
        }
    }
}

fn read(path: &Path) -> Result<Option<String>, Error> {
    match Image::read(path, LIMIT).map_err(|_| Error::History)? {
        Some(image) if image.mode == 0o600 => Ok(Some(image.text)),
        Some(_) => Err(Error::History),
        None => Ok(None),
    }
}

fn replace(
    lock: &DirectoryLock,
    path: &Path,
    expected: Option<&str>,
    next: Option<&str>,
) -> Result<(), Error> {
    let name = path
        .file_name()
        .and_then(|v| v.to_str())
        .ok_or(Error::History)?;
    let image = |text: &str| Image {
        text: text.to_owned(),
        mode: 0o600,
    };
    managed_file::replace(lock, name, LIMIT, &expected.map(image), &next.map(image))
        .map_err(|_| Error::History)
}

pub(super) fn lookup(current: &Snapshot) -> Result<Option<Change>, Error> {
    let slot = Slot::at(&private_dir()?, current.target());
    // A Studio crash between a successful write and the second observation
    // must not lose undo. No record can apply to a different instance.
    for path in [&slot.pending, &slot.current] {
        if let Some(record) = read(path)?
            && let Ok(plan) = current.undo(&record)
        {
            return Ok(Some(plan));
        }
    }
    Ok(None)
}

pub(super) struct Staged {
    slot: Slot,
    record: String,
    previous: Option<String>,
    lock: DirectoryLock,
}

impl Staged {
    pub fn prepare(change: &Change) -> Result<Self, Error> {
        let dir = private_dir()?;
        Self::stage(
            &dir,
            change.before().target(),
            change.undo_record(),
            |record| change.before().undo(record).is_ok(),
        )
    }

    fn stage(
        dir: &Path,
        target: &Target,
        record: String,
        active: impl Fn(&str) -> bool,
    ) -> Result<Self, Error> {
        let file = open_dir(dir).map_err(|_| Error::History)?;
        let lock = DirectoryLock::acquire(file).map_err(|e| {
            if e.kind() == io::ErrorKind::WouldBlock {
                Error::Control(Reason::Busy)
            } else {
                Error::History
            }
        })?;
        let slot = Slot::at(&anchored(&lock), target);
        let mut previous = read(&slot.current)?;
        let pending = read(&slot.pending)?;
        // A prior successful write can outlive its UI. Recover its receipt
        // only if the current live identity still matches, then stage ours.
        if let Some(old) = pending.as_deref().filter(|text| active(text)) {
            replace(&lock, &slot.current, previous.as_deref(), Some(old))?;
            previous = Some(old.to_owned());
        }
        replace(&lock, &slot.pending, pending.as_deref(), Some(&record))?;
        Ok(Self {
            slot,
            record,
            previous,
            lock,
        })
    }

    pub fn commit(self) -> Result<(), Error> {
        if read(&self.slot.pending)?.as_ref() != Some(&self.record) {
            return Err(Error::History);
        }
        replace(
            &self.lock,
            &self.slot.current,
            self.previous.as_deref(),
            Some(&self.record),
        )?;
        self.discard()
    }

    pub fn discard(self) -> Result<(), Error> {
        replace(&self.lock, &self.slot.pending, Some(&self.record), None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::MetadataExt};

    #[test]
    fn private_staging_cancellation_recovery_and_independent_targets() {
        let fixture = fs_safe::sockets::SocketWorkspace::new().unwrap();
        let dir = fixture.path();
        let target = Target::package("org.App.game").unwrap();
        let slot = Slot::at(dir, &target);
        let stage =
            |record: &str| Staged::stage(dir, &target, record.into(), |s| s == "after-crash");
        let first = stage("first").unwrap();
        assert_eq!(read(&slot.pending).unwrap().as_deref(), Some("first"));
        assert_eq!(read(&slot.current).unwrap(), None);
        assert!(matches!(
            stage("duplicate"),
            Err(Error::Control(Reason::Busy))
        ));
        // Mimic a descriptor inherited while another thread spawns a child.
        let duplicate = first.lock.try_clone().unwrap();
        first.commit().unwrap();
        assert_eq!(fs::metadata(&slot.current).unwrap().mode() & 0o777, 0o600);
        stage("cancelled").unwrap().discard().unwrap();
        assert_eq!(read(&slot.current).unwrap().as_deref(), Some("first"));
        drop(duplicate);
        drop(stage("after-crash").unwrap());
        stage("cancelled").unwrap().discard().unwrap();
        assert_eq!(read(&slot.current).unwrap().as_deref(), Some("after-crash"));
        assert_eq!(
            read(&Slot::at(dir, &Target::Container).current).unwrap(),
            None
        );
    }

    #[test]
    fn a_changed_receipt_is_neither_overwritten_nor_removed() {
        let fixture = fs_safe::sockets::SocketWorkspace::new().unwrap();
        let dir = fixture.path();
        let target = Target::Container;
        let slot = Slot::at(dir, &target);
        let stage = || Staged::stage(dir, &target, "plan".into(), |_| false).unwrap();
        stage().commit().unwrap();
        let current = stage();
        fs::write(&slot.current, "external").unwrap();
        assert_eq!(current.commit(), Err(Error::History));
        assert_eq!(read(&slot.current).unwrap().as_deref(), Some("external"));
        let pending = stage();
        fs::write(&slot.pending, "other").unwrap();
        assert_eq!(pending.discard(), Err(Error::History));
        assert_eq!(read(&slot.pending).unwrap().as_deref(), Some("other"));
    }

    #[test]
    fn refuses_symlinks_and_unknown_permissions() {
        let fixture = fs_safe::sockets::SocketWorkspace::new().unwrap();
        let dir = fixture.path();
        let target = Target::Container;
        let slot = Slot::at(dir, &target);
        let custom = dir.join("config");
        fs::write(
            &custom,
            b"lxc.cgroup2.cpuset.cpus = 3\nlxc.hook.start = /custom\n",
        )
        .unwrap();
        std::os::unix::fs::symlink(&custom, &slot.pending).unwrap();
        assert!(matches!(
            Staged::stage(dir, &target, "bad".into(), |_| false),
            Err(Error::History)
        ));
        assert_eq!(
            fs::read(&custom).unwrap(),
            b"lxc.cgroup2.cpuset.cpus = 3\nlxc.hook.start = /custom\n"
        );
        fs::remove_file(&slot.pending).unwrap();
        fs::hard_link(custom, &slot.current).unwrap();
        assert_eq!(read(&slot.current), Err(Error::History));
    }
}
