//! The root lease serializes complete display trials. Acquire only one
//! additional directory lock at a time, for the private receipt first and
//! the display fragment second. Rollback consumes exact installed identities,
//! never a potentially newer editor's file with byte-identical contents.

use super::{
    Checked, Error, FILE, History, Image, MAX_BYTES, Outputs, Snapshot, Store, Targets, anchored,
    directory, image, open_dir, read, storage,
};
use crate::fs_safe::{effective_uid, transaction::Directory};
use crate::niri::display::{document, model::DisplayEdit};
use std::ffi::OsStr;
use std::io::{self, ErrorKind};
use std::os::unix::fs::DirBuilderExt;

pub(in crate::niri::display) struct RecordWrite {
    written: History,
    installed: Option<Snapshot>,
}

impl Store {
    /// Only the verified, kept preview may reach this point. Persist the
    /// exact before and after images before creating even a first override.
    pub(in crate::niri::display) fn save(
        &mut self,
        desired: &Option<Image>,
        edits: Vec<DisplayEdit>,
        requested: &Targets,
        undo: bool,
    ) -> Checked<RecordWrite> {
        if self.lease.is_none() {
            return Err(Error::Busy);
        }
        self.unchanged()?;
        let bytes = self.receipt(desired, edits, requested, undo)?;
        let written = self.history()?.replace(self, Some(&bytes), || {
            self.verify_files(self.target.as_ref())
        })?;
        match self.publish(desired, &written) {
            Ok(installed) => Ok(RecordWrite { written, installed }),
            Err(error) => {
                // A late fsync/rename failure may mean the old file has
                // already moved. Keep its only backup on uncertain outcomes.
                self.require_original()
                    .and_then(|_| self.restore_record(&written))
                    .map_err(|_| Error::RecoveryIncomplete)?;
                Err(error)
            }
        }
    }

    fn require_original(&self) -> Checked<()> {
        self.verify_root()?;
        if self.conf.is_none() && self.target.is_none() {
            return Ok(());
        }
        let current = read(&self.canonical, document::DISPLAY_FILE)?;
        // The atomic primitive can restore the original inode after a
        // rejected postcheck. That changes only ctime on Linux.
        match (current, self.target.as_ref()) {
            (None, None) => Ok(()),
            (Some(mut actual), Some(original)) => {
                actual.stamp.ctime = original.stamp.ctime;
                if actual == *original {
                    Ok(())
                } else {
                    Err(Error::Conflict)
                }
            }
            _ => Err(Error::Conflict),
        }
    }

    fn restore_record(&self, written: &History) -> Checked<()> {
        let previous = self
            .history()?
            .file
            .as_ref()
            .map(|value| value.data.as_slice());
        written.replace(self, previous, || self.verify_root())?;
        Ok(())
    }

    pub(in crate::niri::display) fn check_publication(
        &self,
        desired: &Option<Image>,
        record: &RecordWrite,
        outputs: &Outputs,
        undo: bool,
    ) -> Checked<()> {
        if record.installed.as_ref().map(image).transpose()? != *desired {
            return Err(Error::Conflict);
        }
        // A Saved message promises a usable undo control. Read it again
        // through the same path as a new Studio page after the reload.
        if !undo
            && !Self::open(self.paths.clone(), false)?
                .context(outputs)?
                .can_undo
        {
            return Err(Error::NoUndo);
        }
        record.written.verify(self)?;
        self.verify_files(record.installed.as_ref())
    }

    /// Niri rejected or did not confirm the reload. Unrelated edits in an
    /// include must not prevent restoration of our own exact fragment.
    pub(in crate::niri::display) fn reverse_publication(
        &self,
        desired: &Option<Image>,
        record: RecordWrite,
    ) -> Checked<()> {
        if desired != &self.original {
            self.exchange(record.installed.as_ref(), &self.original, |_| {
                self.verify_root()
            })?;
        }
        self.restore_record(&record.written)
    }

    fn publish(&mut self, desired: &Option<Image>, written: &History) -> Checked<Option<Snapshot>> {
        self.verify_files(self.target.as_ref())?;
        written.verify(self)?;
        if &self.original == desired {
            return Ok(self.target.clone());
        }
        if self.conf.is_none() {
            let path = anchored(&self.root).join("conf");
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&path)
                .map_err(storage)?;
            let conf = open_dir(&path).map_err(storage)?;
            self.conf_id = Some(directory(&conf)?);
            self.conf = Some(conf);
            self.root.sync_all().map_err(storage)?;
            self.graph
                .after_root_entry_change()
                .map_err(|_| Error::Conflict)?;
        }
        self.verify_files(self.target.as_ref())?;
        self.exchange(self.target.as_ref(), desired, |actual| {
            self.verify_files(actual)?;
            written.verify(self)
        })
    }

    fn exchange(
        &self,
        expected: Option<&Snapshot>,
        desired: &Option<Image>,
        check: impl FnOnce(Option<&Snapshot>) -> Checked<()>,
    ) -> Checked<Option<Snapshot>> {
        self.verify_root()?;
        let dir =
            Directory::open(&self.canonical.join("conf"), effective_uid()).map_err(storage)?;
        if Some(dir.identity().map_err(storage)?) != self.conf_id {
            return Err(Error::Conflict);
        }
        let lock = dir.lock().map_err(storage)?;
        self.verify_root()?;
        lock.replace(
            OsStr::new(FILE),
            MAX_BYTES,
            expected,
            desired
                .as_ref()
                .map(|value| (value.text.as_bytes(), value.mode)),
            |actual| check(actual).map_err(|_| io::Error::from(ErrorKind::AlreadyExists)),
        )
        .map_err(storage)
    }
}
