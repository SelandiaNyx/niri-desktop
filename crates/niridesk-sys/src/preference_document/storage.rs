//! Secure worker I/O for scoped JSON documents. All readers use pinned owned
//! directories. Missing state on first launch remains a read-only default.
//! Lock order matches Shell and LanguageDocument (file history, then state root).
//! Snapshot replacement and durable rollback use existing filesystem primitives.

use super::{Document, EMPTY, File, LIMIT, fields};
use crate::fs_safe::{effective_uid, transaction::Directory};
use niridesk_config::{
    history::{self, History, Receipt},
    proof::{self, Operation},
};
use std::{
    ffi::OsStr,
    io::{self, ErrorKind},
    path::Path,
};

const HISTORY: &str = "preference-history";

/// The state directory can be absent before the first launch. A read
/// must not create it. For a write descend only from a pinned, owned
/// ancestor, preserving the mode of any pre-existing XDG directory.
pub(crate) fn writable_root(path: &Path, uid: u32) -> io::Result<Directory> {
    let mut missing = Vec::new();
    let mut candidate = path;
    let mut dir = loop {
        match Directory::open(candidate, uid) {
            Ok(dir) => break dir,
            Err(error) if error.kind() == ErrorKind::NotFound && missing.len() < 32 => {
                missing.push(candidate.file_name().ok_or(ErrorKind::InvalidInput)?);
                candidate = candidate.parent().ok_or(ErrorKind::InvalidInput)?;
            }
            Err(error) => return Err(error),
        }
    };
    for child in missing.into_iter().rev() {
        dir = dir.child(child, true, true)?;
    }
    Ok(dir)
}

fn journal(dir: &Directory, file: File, create: bool) -> io::Result<Directory> {
    dir.child(OsStr::new(HISTORY), create, true)?
        .child(OsStr::new(file.name()), create, true)
}

impl Document {
    pub(crate) fn open_in(root: &Path, file: File) -> io::Result<Self> {
        let uid = effective_uid();
        let dir = match Directory::open(root, uid) {
            Ok(dir) => dir,
            Err(e)
                if e.kind() == ErrorKind::NotFound
                    && root.file_name() == Some(OsStr::new("niridesk")) =>
            {
                return Ok(Self {
                    root: root.to_owned(),
                    root_id: None,
                    file,
                    snapshot: None,
                    text: EMPTY.to_owned(),
                    undo: None,
                });
            }
            Err(e) => return Err(e),
        };
        let snapshot = dir.read(OsStr::new(file.name()), LIMIT)?;
        let text = snapshot
            .as_ref()
            .map(|s| std::str::from_utf8(&s.data))
            .transpose()
            .map_err(|_| ErrorKind::InvalidData)?
            .unwrap_or(EMPTY);
        fields::validate(file, text)?;
        let scope = proof::scope_key(file.name(), &root.join(file.name()));
        let base = proof::version(&scope, snapshot.as_ref());
        // A bad history must never grant an undo. Keep the current values
        // readable; History::begin refuses a malformed journal before saving.
        let undo = journal(&dir, file, false)
            .ok()
            .and_then(|j| history::latest(&j, &scope, uid, &base).ok().flatten())
            .filter(|receipt| {
                snapshot.is_some()
                    && fields::reproduces(file, receipt.original().unwrap_or(EMPTY), text)
            });
        dir.verify()?;
        Ok(Self {
            root: root.to_owned(),
            root_id: Some(dir.identity()?),
            file,
            text: text.to_owned(),
            snapshot,
            undo,
        })
    }

    pub(super) fn verify_schedule(&self, plan: Option<[u8; 32]>) -> io::Result<()> {
        if let Some(expected) = plan {
            let active = super::DayNightDocument::open_in(&self.root)?;
            if self.file != File::Appearance
                || expected != active.revision()
                || active.values().mode == super::DayNightMode::Off
            {
                return Err(ErrorKind::AlreadyExists.into());
            }
        }
        Ok(())
    }

    pub(super) fn publish(
        &self,
        next: Option<&str>,
        undo: Option<&Receipt>,
        plan: Option<[u8; 32]>,
    ) -> io::Result<Self> {
        let uid = effective_uid();
        let name = OsStr::new(self.file.name());
        let dir = if self.root_id.is_none() && undo.is_none() {
            writable_root(&self.root, uid)?
        } else {
            Directory::open(&self.root, uid)?
        };
        let root_id = dir.identity()?;
        if self.root_id.is_some_and(|old| old != root_id) {
            return Err(ErrorKind::AlreadyExists.into());
        }
        let scope = proof::scope_key(self.file.name(), &self.root.join(name));
        let base = proof::version(&scope, self.snapshot.as_ref());
        // Reject an already stale preview without creating an empty journal.
        // A second check remains mandatory after both locks are acquired.
        if dir.read(name, LIMIT)? != self.snapshot {
            return Err(ErrorKind::AlreadyExists.into());
        }
        let store = journal(&dir, self.file, undo.is_none())?;
        let history = History::begin(&store, &scope, uid, &base)?;
        let lock = dir.lock()?;
        if dir.read(name, LIMIT)? != self.snapshot {
            return Err(ErrorKind::AlreadyExists.into());
        }
        // An automatic transition may have waited behind a manual save or
        // disabling the schedule. Both documents share the state root lock.
        // The plan is read without taking a second journal lock.
        self.verify_schedule(plan)?;
        let (op, nonce) = if let Some(receipt) = undo {
            if history.undo(receipt.nonce())? != receipt {
                return Err(ErrorKind::AlreadyExists.into());
            }
            (Operation::Undo, receipt.nonce().to_owned())
        } else {
            (Operation::Save, proof::new_nonce()?)
        };
        let prepared = history.prepare(op, &nonce, self.snapshot.as_ref().map(|_| self.raw()))?;
        let mode = self.snapshot.as_ref().map_or(0o600, |s| s.stamp.mode);
        let installed = lock.replace(
            name,
            LIMIT,
            self.snapshot.as_ref(),
            next.map(|s| (s.as_bytes(), mode)),
            |image| prepared.complete(&proof::version(&scope, image)),
        )?;
        let checked = Self::open_in(&self.root, self.file)?;
        if checked.root_id != Some(root_id)
            || checked.snapshot != installed
            || checked.snapshot.as_ref().map(|_| checked.raw()) != next
            || (undo.is_none() && checked.undo.as_ref().is_none_or(|r| r.nonce() != nonce))
        {
            return Err(ErrorKind::InvalidData.into());
        }
        Ok(checked)
    }
}
