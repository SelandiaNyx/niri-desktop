//! Pinned XDG state directory, scoped history and atomic publication.
//! The lock order is history, state root, backup slots. No untrusted
//! path is used for publication and no external process is invoked.
pub(super) const JOURNAL: &str = "wallpaper-history";

use super::{
    LIMIT, View, WallpaperDocument, WallpaperStateFile, conflict,
    fields::Edits,
    invalid,
    journal::{Pending, Record},
    parse,
};
use crate::{
    fs_safe::{effective_uid, transaction::Directory},
    preference_document::writable_root,
};
use niridesk_config::{
    history::{self, History},
    proof::{self, Operation},
};
use std::{
    ffi::OsStr,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    sync::Arc,
};

fn parent(path: &Path) -> io::Result<&Path> {
    if !path.is_absolute()
        || path.file_name().is_none()
        || path.components().collect::<PathBuf>().as_os_str() != path.as_os_str()
    {
        return Err(invalid());
    }
    path.parent().ok_or_else(invalid)
}

fn scope(path: &Path, root: (u64, u64)) -> String {
    proof::scope_key(&format!("wallpaper-v1/{}/{}", root.0, root.1), path)
}

fn history_dir(root: &Directory, scope: &str, create: bool) -> io::Result<Directory> {
    root.child(OsStr::new(JOURNAL), create, true)?
        .child(OsStr::new(scope), create, true)
}

impl View {
    fn name(&self) -> io::Result<&OsStr> {
        self.path.file_name().ok_or_else(invalid)
    }

    fn read(&self, dir: &Directory, scope: &str) -> io::Result<Option<Record>> {
        let journal = history_dir(dir, scope, false)?;
        let base = proof::version(scope, self.image.as_ref());
        history::latest(&journal, scope, effective_uid(), &base)?
            .map(|receipt| Record::open(self, &journal, receipt, scope))
            .transpose()
    }

    pub(super) fn open(path: &Path) -> io::Result<Self> {
        let mut view = Self {
            path: path.to_owned(),
            root: None,
            image: None,
            values: WallpaperStateFile::default(),
            record: None,
            allow_undo: true,
        };
        let root = match Directory::open(parent(path)?, effective_uid()) {
            Ok(root) => root,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(view),
            Err(err) => return Err(err),
        };
        let id = root.identity()?;
        view.root = Some(id);
        view.image = root.read(view.name()?, LIMIT)?;
        if let Some(file) = &view.image {
            view.values = parse(&file.data)?;
            // A damaged or stale backup never grants an undo. Allow reading
            // the user's settings even if the history store is unavailable.
            view.record = view.read(&root, &scope(path, id)).ok().flatten();
        }
        root.verify()?;
        Ok(view)
    }

    pub(super) fn is_current(&self) -> io::Result<bool> {
        let root = match Directory::open(parent(&self.path)?, effective_uid()) {
            Ok(root) => root,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(self.root.is_none()),
            Err(err) => return Err(err),
        };
        let latest = root.read(self.name()?, LIMIT)?;
        root.verify()?;
        Ok(Some(root.identity()?) == self.root && self.image == latest)
    }

    pub(super) fn publish(
        &self,
        next: Option<&str>,
        edits: &Edits,
        reversing: bool,
    ) -> io::Result<WallpaperDocument> {
        let uid = effective_uid();
        let path = parent(&self.path)?;
        let dir = if self.root.is_some() {
            Directory::open(path, uid)?
        } else {
            writable_root(path, uid)?
        };
        let root = dir.identity()?;
        let name = self.name()?;
        if self.root.is_some_and(|prior| prior != root) || dir.read(name, LIMIT)? != self.image {
            return Err(conflict());
        }
        let scope = scope(&self.path, root);
        let base = proof::version(&scope, self.image.as_ref());
        let store = history_dir(&dir, &scope, !reversing)?;
        // Same order as preference documents. An independent writer can
        // bypass advisory locks, so recheck both the file and its receipt.
        let history = History::begin(&store, &scope, uid, &base)?;
        let lock = dir.lock()?;
        let expected = self.record.as_ref().map(|r| &r.receipt);
        if dir.read(name, LIMIT)? != self.image
            || history::latest(&store, &scope, uid, &base)?.as_ref() != expected
        {
            return Err(conflict());
        }
        if let Some(receipt) = expected
            && history.undo(receipt.nonce())? != receipt
        {
            return Err(conflict());
        }
        // A first-create reversal removes the file and consumes its receipt.
        // A field reversal keeps an inert checkpoint so independently issued
        // tokens for OTHER fields remain verifiable. It offers no redo.
        let (op, nonce) = if next.is_none() {
            if !reversing {
                return Err(invalid());
            }
            (
                Operation::Undo,
                expected.ok_or_else(conflict)?.nonce().to_owned(),
            )
        } else {
            (Operation::Save, proof::new_nonce()?)
        };
        let pending = Pending::prepare(self, &store, &scope, edits, &nonce, reversing)?;
        let prepared = history.prepare(op, &nonce, Some(&pending.raw))?;
        let mode = self.image.as_ref().map_or(0o600, |s| s.stamp.mode);
        let written = lock.replace(
            name,
            LIMIT,
            self.image.as_ref(),
            next.map(|raw| (raw.as_bytes(), mode)),
            |actual| {
                pending.verify(&store, &scope, self)?;
                prepared.complete(&proof::version(&scope, actual))
            },
        )?;
        let verified = Self::open(&self.path)?;
        if verified.root != Some(root)
            || verified.image != written
            || !verified.is_current()?
            || verified.image.as_ref().map(|f| f.data.as_slice()) != next.map(str::as_bytes)
            || verified.record.as_ref().map(|r| r.receipt.nonce()) != next.map(|_| nonce.as_str())
        {
            return Err(invalid());
        }
        Ok(WallpaperDocument(Arc::new(verified)))
    }
}
