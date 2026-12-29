//! Blocking, XDG state-relative application preference transactions. Call on
//! a worker. One non-blocking directory lock per file family protects read,
//! validation, snapshot publication and replacement across Studio instances.
//! Nothing is created during inspection. No paths come from JSON or app IDs.

use std::fs::{self, File};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::Path;

use crate::fs_safe::ensure_owned_private_dir;
use crate::managed_file::{DirectoryLock, Image, anchored, open_dir, replace, same_dir};

use super::codec::{MAX_APPS, normalize, patch_record, strict_value, validate_id};
use super::history::{self, Change, json};
use crate::json_document::Object;
use super::{
    AppPreference, PreferenceError as Error, PreferenceKind as Kind, PreferenceState, UndoStatus,
};

const HISTORY: &str = ".app-undo";

fn history_dir(root: &File, kind: Kind, create: bool) -> io::Result<File> {
    let dir = anchored(root).join(HISTORY);
    if create {
        ensure_owned_private_dir(&dir)?;
    }
    let parent = open_dir(&dir)?;
    let group = anchored(&parent).join(match kind {
        Kind::Cpu => "cpu",
        Kind::Gpu => "gpu",
        Kind::Launch => "launch",
    });
    if create {
        ensure_owned_private_dir(&group)?;
    }
    open_dir(&group)
}

fn read_file(dir: &File, kind: Kind) -> Result<Option<Image>, Error> {
    let path = anchored(dir).join(kind.filename());
    let limit = kind.limit();
    Image::read(&path, limit).map_err(|error| {
        if error.kind() != io::ErrorKind::InvalidData {
            return error.into();
        }
        // Image::read enforces the limit on the opened fd. This secondary
        // check only distinguishes oversized input from invalid UTF-8 for
        // the error label. It never authorizes a read, overwrite or undo.
        if path
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && m.len() > limit as u64)
        {
            Error::TooLarge
        } else {
            Error::Malformed
        }
    })
}

fn history_status(root: &File, kind: Kind, id: &str, current: &Option<Image>) -> UndoStatus {
    let dir = match history_dir(root, kind, false) {
        Ok(dir) => dir,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return UndoStatus::Missing,
        Err(_) => return UndoStatus::Unreadable,
    };
    let path = anchored(&dir).join(history::filename(id));
    match Image::read(&path, history::LIMIT)
        .map_err(Error::from)
        .and_then(|saved| Change::checked(kind, id, current, &saved))
    {
        Ok(change) => change.status(),
        Err(Error::NoUndo) => UndoStatus::Missing,
        Err(Error::Conflict) => UndoStatus::Conflict,
        Err(_) => UndoStatus::Unreadable,
    }
}

/// The launcher needs just one committed record. Never read backup contents
/// (or another application's environment) to decide what to run.
pub(crate) fn launch_value(state: &Path, id: &str, kind: Kind) -> Result<AppPreference, Error> {
    validate_id(id)?;
    let dir = match open_dir(state) {
        Ok(dir) => dir,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(kind.default_value()),
        Err(e) => return Err(e.into()),
    };
    let current = read_file(&dir, kind)?;
    let root = Object::parse(json(&current), MAX_APPS)?;
    strict_value(kind, root.get(id))
}

/// Inspect one application's settings, including the availability of a matching undo.
pub fn inspect_app_preference(
    state: &Path,
    id: &str,
    kind: Kind,
) -> Result<PreferenceState, Error> {
    validate_id(id)?;
    let dir = match open_dir(state) {
        Ok(dir) => dir,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(PreferenceState {
                value: kind.default_value(),
                history: UndoStatus::Missing,
                changed: false,
            });
        }
        Err(e) => return Err(e.into()),
    };
    let current = read_file(&dir, kind)?;
    let root = Object::parse(json(&current), MAX_APPS)?;
    let value = strict_value(kind, root.get(id))?;
    Ok(PreferenceState {
        value,
        history: history_status(&dir, kind, id, &current),
        changed: false,
    })
}

enum Edit {
    Save(AppPreference),
    Restore,
}

/// Studio supplies the value it displayed. Compatibility callers without a
/// prior read can still update a single record under the same lock.
pub fn save_app_preference(
    state: &Path,
    id: &str,
    expected: Option<&AppPreference>,
    desired: &AppPreference,
) -> Result<PreferenceState, Error> {
    let next = normalize(desired.clone())?;
    transact(state, id, next.kind(), expected, Edit::Save(next))
}

/// Reverse the latest successful change, retaining its inverse for redo.
/// The record post-image must match *byte for byte* even after restarting Studio.
pub fn undo_app_preference(
    state: &Path,
    id: &str,
    expected: &AppPreference,
) -> Result<PreferenceState, Error> {
    transact(state, id, expected.kind(), Some(expected), Edit::Restore)
}

fn transact(
    state: &Path,
    id: &str,
    kind: Kind,
    expected: Option<&AppPreference>,
    edit: Edit,
) -> Result<PreferenceState, Error> {
    validate_id(id)?;
    if !state.is_absolute() || expected.is_some_and(|e| e.kind() != kind) {
        return Err(Error::Invalid);
    }
    let save = matches!(edit, Edit::Save(_));
    if save {
        // Do not chmod an existing user-selected XDG directory.
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(state)?;
    }
    let missing = |e: io::Error| {
        if !save && e.kind() == io::ErrorKind::NotFound {
            Error::NoUndo
        } else {
            e.into()
        }
    };
    let root = open_dir(state).map_err(missing)?;
    let history = DirectoryLock::acquire(history_dir(&root, kind, save).map_err(missing)?)?;
    let current = read_file(&root, kind)?;
    let object = Object::parse(json(&current), MAX_APPS)?;
    let target = object.get(id);
    let active = strict_value(kind, target)?;
    if expected.is_some_and(|e| *e != active) {
        return Err(Error::Conflict);
    }
    let name = history::filename(id);
    let old_undo = Image::read(&anchored(&history).join(&name), history::LIMIT)?;

    let (text, value, redo) = match edit {
        Edit::Save(value) if active == value => {
            return Ok(PreferenceState {
                value,
                history: history_status(&root, kind, id, &current),
                changed: false,
            });
        }
        Edit::Save(value) => {
            let record = patch_record(target, &active, &value)?;
            (Some(object.set(id, record.as_deref())?), value, false)
        }
        Edit::Restore => {
            let change = Change::checked(kind, id, &current, &old_undo)?;
            let (text, value) = change.restore(&current)?;
            (text, value, change.status() == UndoStatus::Undo)
        }
    };
    if text.as_ref().is_some_and(|s| s.len() > kind.limit()) {
        return Err(Error::TooLarge);
    }
    let updated = text.map(|text| Image { text, mode: 0o600 });
    let verified = Object::parse(json(&updated), MAX_APPS)?;
    if strict_value(kind, verified.get(id))? != value {
        return Err(Error::Malformed);
    }
    let change = Change::create(kind, id, &current, &updated, redo)?;
    let backup = Some(change.image()?);
    let verify_dirs = || -> Result<(), Error> {
        let observed = history_dir(&root, kind, false)?.metadata()?;
        let locked = history.metadata()?;
        if !same_dir(&root, state)?
            || observed.dev() != locked.dev()
            || observed.ino() != locked.ino()
        {
            return Err(Error::Conflict);
        }
        Ok(())
    };
    verify_dirs()?;
    replace(&history, &name, history::LIMIT, &old_undo, &backup)?;
    let published = verify_dirs().and_then(|()| {
        replace(&root, kind.filename(), kind.limit(), &current, &updated).map_err(Error::from)
    });
    if let Err(error) = published {
        // A manual edit can still win after preflight. Undo must describe
        // the last *committed* state. Never overwrite a concurrently edited backup.
        replace(&history, &name, history::LIMIT, &backup, &old_undo)?;
        return Err(error);
    }
    Ok(PreferenceState {
        value,
        history: change.status(),
        changed: true,
    })
}
