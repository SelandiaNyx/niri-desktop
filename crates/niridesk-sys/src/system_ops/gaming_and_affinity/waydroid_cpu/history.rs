//! Runtime-only undo journal per Waydroid target. The unprivileged worker
//! snapshots before pkexec, retains the last undo across cancelled prompts and
//! publishes only after readback. Neither the path nor file is trusted by root.
//! Entries contain boot/guest/task identity, never a command or config path.

use super::{Change, Error, Reason, Snapshot, Target};
use crate::{db::sha256_hex, fs_safe};
use std::{
    fs::{self, File},
    io,
    os::unix::fs::MetadataExt,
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
    match fs_safe::read_string_with_metadata_bounded_strict(path, LIMIT, true) {
        Ok((meta, record))
            if meta.uid() == fs_safe::effective_uid()
                && meta.mode() & 0o077 == 0
                && meta.nlink() == 1 =>
        {
            Ok(Some(record))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        _ => Err(Error::History),
    }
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
    _lock: File,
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
        let lock = File::open(dir).map_err(|_| Error::History)?;
        lock.try_lock().map_err(|_| Error::Control(Reason::Busy))?;
        let slot = Slot::at(dir, target);
        let _ = read(&slot.current)?;
        // Promote a prior interrupted but verified write before replacing its
        // pending record, so cancelling this prompt cannot discard that undo.
        if let Some(previous) = read(&slot.pending)?
            && active(&previous)
        {
            save(&slot.current, &previous)?;
        }
        save(&slot.pending, &record)?;
        Ok(Self {
            slot,
            record,
            _lock: lock,
        })
    }

    pub fn commit(self) -> Result<(), Error> {
        save(&self.slot.current, &self.record)?;
        self.discard()
    }

    pub fn discard(self) -> Result<(), Error> {
        fs::remove_file(&self.slot.pending).map_err(|_| Error::History)
    }
}

fn save(path: &Path, text: &str) -> Result<(), Error> {
    if text.len() > LIMIT {
        return Err(Error::History);
    }
    fs_safe::atomic_write_bytes_strict(path, text.as_bytes(), 0o600, true)
        .map_err(|_| Error::History)
}

#[cfg(test)]
mod tests {
    use super::*;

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
        first.commit().unwrap();
        assert_eq!(fs::metadata(&slot.current).unwrap().mode() & 0o777, 0o600);
        stage("cancelled").unwrap().discard().unwrap();
        assert_eq!(read(&slot.current).unwrap().as_deref(), Some("first"));
        drop(stage("after-crash").unwrap());
        stage("cancelled").unwrap().discard().unwrap();
        assert_eq!(read(&slot.current).unwrap().as_deref(), Some("after-crash"));
        assert_eq!(
            read(&Slot::at(dir, &Target::Container).current).unwrap(),
            None
        );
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
