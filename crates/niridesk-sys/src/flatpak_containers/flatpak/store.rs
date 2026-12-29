//! Read the same per-user override used by Flatpak. Transactions lock both
//! the private undo directory and the user's overrides directory. A backup
//! is published before each compare-and-swap, including undo and redo.
//! No system files or directories belonging to other applications are changed.

use std::fs::{DirBuilder, File};
use std::io::{self, ErrorKind};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{FlatpakAction, FlatpakAppInfo, FlatpakError as Error, keyfile};
use crate::db::sha256_hex;
use crate::fs_safe::ensure_owned_private_dir;
use crate::managed_file::{DirectoryLock, Image, anchored, open_dir, replace, same_dir};

const LIMIT: usize = 256 * 1024;
const BACKUP_LIMIT: usize = LIMIT * 6 + 2048;

fn storage(error: io::Error) -> Error {
    match error.kind() {
        ErrorKind::AlreadyExists => Error::Changed,
        ErrorKind::WouldBlock => Error::Busy,
        _ => Error::UnsafeOverride,
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Store {
    pub user: PathBuf,
    pub history: PathBuf,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    previous: Option<Image>,
    signature: String,
    redo: bool,
}

// A deployment change or a manual edit invalidates the inverse. No filename,
// application ID or external command is accepted from serialized history.
fn sign(
    identity: &str,
    before: &Option<Image>,
    after: &Option<Image>,
    redo: bool,
) -> Result<String, Error> {
    let bytes =
        serde_json::to_vec(&(identity, before, after, redo)).map_err(|_| Error::UnsafeOverride)?;
    Ok(sha256_hex(&bytes))
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Snapshot {
    id: String,
    identity: String,
    file: Option<Image>,
    backup: Option<Image>,
}

impl Snapshot {
    pub fn text(&self) -> &str {
        self.file.as_ref().map_or("", |image| image.text.as_str())
    }

    fn inverse(&self) -> Result<Record, Error> {
        let image = self.backup.as_ref().ok_or(Error::CannotUndo)?;
        let record: Record = serde_json::from_str(&image.text).map_err(|_| Error::CannotUndo)?;
        if record.signature != sign(&self.identity, &record.previous, &self.file, record.redo)? {
            return Err(Error::CannotUndo);
        }
        if let Some(before) = &record.previous {
            before.validate(LIMIT).map_err(storage)?;
            keyfile::patch(&before.text, None)?;
        }
        Ok(record)
    }

    pub fn undo(&self) -> Option<bool> {
        self.inverse().ok().map(|r| r.redo)
    }

    fn desired(&self, action: FlatpakAction) -> Result<Self, Error> {
        let (file, redo) = match action {
            FlatpakAction::Set(..) | FlatpakAction::Reset => {
                let change = if let FlatpakAction::Set(perm, allow) = action {
                    Some((perm, allow))
                } else {
                    None
                };
                let image = Image {
                    text: keyfile::patch(self.text(), change)?,
                    mode: self.file.as_ref().map_or(0o600, |image| image.mode),
                };
                image.validate(LIMIT).map_err(storage)?;
                (Some(image), false)
            }
            FlatpakAction::Undo => {
                let old = self.inverse()?;
                (old.previous, !old.redo)
            }
            _ => return Err(Error::Unsupported),
        };
        if self.file == file || (self.file.is_none() && matches!(action, FlatpakAction::Reset)) {
            return Err(Error::Changed);
        }
        let record = Record {
            previous: self.file.clone(),
            signature: sign(&self.identity, &self.file, &file, redo)?,
            redo,
        };
        let backup = Image {
            text: serde_json::to_string(&record).map_err(|_| Error::UnsafeOverride)?,
            mode: 0o600,
        };
        backup.validate(BACKUP_LIMIT).map_err(storage)?;
        Ok(Self {
            file,
            backup: Some(backup),
            ..self.clone()
        })
    }
}

fn history_name(id: &str) -> String {
    format!("{}.json", sha256_hex(id.as_bytes()))
}

fn read(root: &Path, name: &str, limit: usize) -> io::Result<Option<Image>> {
    match open_dir(root) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
        Ok(dir) => Image::read(&anchored(&dir).join(name), limit),
    }
}

impl Store {
    pub fn snapshot(
        &self,
        app: &FlatpakAppInfo,
        peers: &[FlatpakAppInfo],
    ) -> Result<Snapshot, Error> {
        app.check()?;
        // A custom XDG root must not alias the installation and undo store.
        // Never tighten the mode of an existing non-private directory.
        if self.history.starts_with(&self.user) || self.user.starts_with(&self.history) {
            return Err(Error::UnsafeOverride);
        }
        if let Ok(history) = open_dir(&self.history)
            && history.metadata().map_err(storage)?.mode() & 0o077 != 0
        {
            return Err(Error::UnsafeOverride);
        }
        let id = &app.app_id;
        // A symlinked user installation should not redirect edits to a second tree.
        let file = match open_dir(&self.user) {
            Ok(root) => read(&anchored(&root).join("overrides"), id, LIMIT).map_err(storage)?,
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => return Err(storage(e)),
        };
        let backup = read(&self.history, &history_name(id), BACKUP_LIMIT).map_err(storage)?;
        if let Some(image) = &backup
            && image.mode != 0o600
        {
            return Err(Error::UnsafeOverride);
        }
        let key =
            serde_json::to_vec(&(&self.user, id, peers)).map_err(|_| Error::UnsafeOverride)?;
        Ok(Snapshot {
            file,
            backup,
            id: id.clone(),
            identity: sha256_hex(&key),
        })
    }

    pub fn apply(&self, before: &Snapshot, action: FlatpakAction) -> Result<Transaction, Error> {
        let after = before.desired(action)?;
        // Only tighten the NiriDesk-owned history. The user may have chosen
        // different modes for the Flatpak installation or overrides directory.
        ensure_owned_private_dir(&self.history).map_err(storage)?;
        let history =
            DirectoryLock::acquire(open_dir(&self.history).map_err(storage)?).map_err(storage)?;
        DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(&self.user)
            .map_err(storage)?;
        let root = open_dir(&self.user).map_err(storage)?;
        let path = anchored(&root).join("overrides");
        match DirBuilder::new().mode(0o700).create(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(storage(e)),
        }
        let dir = DirectoryLock::acquire(open_dir(&path).map_err(storage)?).map_err(storage)?;
        let tx = Transaction {
            root,
            dir,
            history,
            store: self.clone(),
            before: before.clone(),
            after,
        };
        tx.check_dirs()?;
        tx.save_backup(&tx.before, &tx.after)?;
        if let Err(error) = tx.write(&tx.before, &tx.after) {
            tx.save_backup(&tx.after, &tx.before)
                .map_err(|_| Error::Readback)?;
            return Err(error);
        }
        Ok(tx)
    }
}

pub(super) struct Transaction {
    root: File,
    dir: DirectoryLock,
    history: DirectoryLock,
    store: Store,
    before: Snapshot,
    pub after: Snapshot,
}

impl Transaction {
    pub fn check_dirs(&self) -> Result<(), Error> {
        if !same_dir(&self.root, &self.store.user).map_err(storage)?
            || !same_dir(&self.dir, &self.store.user.join("overrides")).map_err(storage)?
            || !same_dir(&self.history, &self.store.history).map_err(storage)?
        {
            return Err(Error::Changed);
        }
        Ok(())
    }

    fn write(&self, current: &Snapshot, next: &Snapshot) -> Result<(), Error> {
        self.check_dirs()?;
        replace(&self.dir, &current.id, LIMIT, &current.file, &next.file).map_err(storage)
    }

    fn save_backup(&self, current: &Snapshot, next: &Snapshot) -> Result<(), Error> {
        replace(
            &self.history,
            &history_name(&current.id),
            BACKUP_LIMIT,
            &current.backup,
            &next.backup,
        )
        .map_err(storage)
    }

    /// Never undo a third party's intervening edit, even after a failed probe.
    pub fn rollback(self) -> Result<(), Error> {
        self.write(&self.after, &self.before)?;
        self.save_backup(&self.after, &self.before)?;
        self.check_dirs()?;
        if read(
            &anchored(&self.root).join("overrides"),
            &self.before.id,
            LIMIT,
        )
        .map_err(storage)?
            != self.before.file
        {
            return Err(Error::Readback);
        }
        Ok(())
    }
}
