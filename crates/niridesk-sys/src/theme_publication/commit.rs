//! One inspected file per transaction. Lock order is Niri root when applicable,
//! selection, history,
//! then destination directory. Publish the bookmark and undo receipt inside
//! the verified target exchange. Any failed nested commit requests rollback.
//! Unknown outcomes are never retried by this operation.

use super::{
    Issue, Review, Selection,
    selection::{Mode, Record},
};
use crate::fs_safe::{
    effective_uid,
    transaction::{Directory, Snapshot},
};
use niridesk_config::{
    history::History,
    proof::{self, Operation},
};
use std::ffi::OsStr;

impl Review {
    /// An explicit one-time update also stops an older subscription. The
    /// review UI spells this out. Undo always stops future publications.
    pub fn apply(&self, follow: bool) -> Result<(), Issue> {
        self.commit(if follow { Mode::Follow } else { Mode::Off }, false)
    }

    pub fn undo(&self) -> Result<(), Issue> {
        self.commit(Mode::Off, true)
    }

    fn verify_target(&self) -> Result<(), Issue> {
        if let Some(tree) = &self.tree {
            tree.verify(None).map_err(|_| Issue::Changed)?;
        }
        let now = self.selection.roots.resource(self.target())?;
        if now.link != self.current.link
            || now.parent != self.current.parent
            || now.image != self.current.image
        {
            return Err(Issue::Changed);
        }
        Ok(())
    }

    fn confirm(&self, record: &Record, image: Option<&Snapshot>) -> Result<(), Issue> {
        let roots = &self.selection.roots;
        let state = Selection::open_in(roots, self.target()).map_err(|_| Issue::Unverified)?;
        let installed = roots
            .resource(self.target())
            .map_err(|_| Issue::Unverified)?;
        if installed.link != self.current.link
            || installed.image.as_ref() != image
            || state.record.as_ref() != Some(record)
        {
            return Err(Issue::Unverified);
        }
        Ok(())
    }

    pub(super) fn commit(&self, mode: Mode, undo: bool) -> Result<(), Issue> {
        let choice = &self.selection;
        let target = choice.target;
        let src = self.current.text()?;
        let (next, op) = if undo {
            (
                self.receipt.as_ref().ok_or(Issue::Changed)?.original(),
                Operation::Undo,
            )
        } else {
            let next = self.proposed.as_ref().map_err(|e| *e)?;
            self.check_dependencies()?;
            (Some(next.as_str()), Operation::Save)
        };
        self.verify_target()?;
        let same = src == next;
        if same && mode == Mode::Off {
            if choice.follows() {
                return choice.stop();
            }
            return Ok(());
        }
        // Validate before taking any history locks and before creating
        // state. A failed validation cannot disturb an earlier undo.
        if let Some(tree) = &self.tree {
            tree.validate_worker(super::review::PALETTE, next)
                .map_err(|_| Issue::InvalidTheme)?;
        }
        // Palette reloads and display trials share the compositor. Do
        // not take its root lock for unrelated GTK or terminal files.
        let niri = self
            .tree
            .as_ref()
            .map(|tree| Directory::open(tree.canonical(), effective_uid()))
            .transpose()?;
        let _root_lock = niri.as_ref().map(Directory::lock).transpose()?;
        let records = choice
            .roots
            .records(target, true)?
            .ok_or(Issue::UnsafeRecord)?;
        let guard = records.lock()?;
        choice.still_current(&records)?;
        let before = self.current.image.as_ref();
        let base = proof::version(&self.scope, before);
        let make_record = |version, undo| Record {
            scope: self.scope.clone(),
            version,
            mode,
            scale: self.scale.to_bits(),
            undo,
        };
        if same {
            // A first opt-in may bind an already matching generated asset.
            // Keep its previous receipt if there is one. The target inode
            // itself never changes during a consent-only transaction.
            let parent = choice
                .roots
                .parent(target, false, self.current.link.as_ref())?
                .ok_or(Issue::Changed)?;
            let _lock = parent.lock()?;
            self.verify_target()?;
            self.check_dependencies()?;
            let receipt = self.receipt.as_ref().map(|r| {
                (
                    r.nonce().to_owned(),
                    proof::content(&self.scope, r.original()),
                )
            });
            let record = make_record(base, receipt);
            if choice.record.as_ref() != Some(&record) {
                choice.persist(&guard, &record, || {
                    self.check_dependencies()?;
                    self.verify_target()
                        .map_err(|_| std::io::Error::from(std::io::ErrorKind::AlreadyExists))
                })?;
            }
            return self.confirm(&record, before);
        }

        let history_dir = records.child(OsStr::new("undo"), !undo, true)?;
        let history = History::begin(&history_dir, &self.scope, effective_uid(), &base)?;
        let nonce = if undo {
            let receipt = self.receipt.as_ref().ok_or(Issue::Changed)?;
            if history.undo(receipt.nonce())? != receipt {
                return Err(Issue::Changed);
            }
            receipt.nonce().to_owned()
        } else {
            proof::new_nonce()?
        };
        let parent = choice
            .roots
            .parent(target, true, self.current.link.as_ref())?
            .ok_or(Issue::UnsafeFile)?;
        let lock = parent.lock()?;
        let name = self.current.path.file_name().ok_or(Issue::UnsafeFile)?;
        if self
            .current
            .parent
            .is_some_and(|id| Some(id) != parent.identity().ok())
            || parent.read(name, super::LIMIT)?.as_ref() != before
        {
            return Err(Issue::Changed);
        }
        let prepared = history.prepare(op, &nonce, src)?;
        choice.still_current(&records)?;
        if !undo {
            self.check_dependencies()?;
        }
        let file_mode = before.map_or(0o600, |i| i.stamp.mode);
        let proposed = next.map(|s| (s.as_bytes(), file_mode));
        let record = |image: Option<&Snapshot>| {
            let version = proof::version(&self.scope, image);
            make_record(
                version,
                (!undo).then(|| (nonce.clone(), proof::content(&self.scope, src))),
            )
        };
        if let Some(tree) = &self.tree {
            tree.verify(None).map_err(|_| Issue::Changed)?;
        }
        let installed = lock.replace(name, super::LIMIT, before, proposed, |image| {
            if let Some(tree) = &self.tree {
                tree.verify_slot(Some((std::path::Path::new(super::review::PALETTE), image)))?;
            }
            choice.still_current(&records)?;
            if !undo {
                self.check_dependencies()?;
            }
            if super::deployment::Link::read(&choice.roots, target)
                .ok()
                .as_ref()
                != Some(&self.current.link)
            {
                return Err(std::io::ErrorKind::AlreadyExists.into());
            }
            let installed = record(image);
            choice.persist(&guard, &installed, || prepared.complete(&installed.version))
        })?;
        self.confirm(&record(installed.as_ref()), installed.as_ref())
    }
}
