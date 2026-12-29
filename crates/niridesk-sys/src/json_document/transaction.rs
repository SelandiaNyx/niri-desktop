//! Single-document transactions for private, user-editable JSON files. Borrowed
//! records never cross the worker boundary. Callers provide both the typed parser
//! and an edit on the locked, current text. Never feed UI fallback data to a write.
//! Private snapshots contain the previous text only, plus a fingerprint of the
//! expected result. Nothing here accepts a path or permissions from a snapshot.

use std::fs;
use std::io::{self, ErrorKind};
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::db::sha256_hex;
use crate::managed_file::{DirectoryLock, Image, anchored, open_dir, replace, same_dir};

pub(crate) enum Change {
    Write(String),
    Undo,
    Keep,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    filename: String,
    before: Option<String>,
    after: Option<String>,
}

fn digest(image: &Option<Image>) -> Option<String> {
    image
        .as_ref()
        .map(|image| sha256_hex(image.text.as_bytes()))
}

fn private(text: String) -> Image {
    Image { text, mode: 0o600 }
}

fn invalid() -> io::Error {
    ErrorKind::InvalidData.into()
}

pub(crate) fn update<T>(
    path: &Path,
    limit: usize,
    parse: impl Fn(Option<&str>) -> io::Result<T>,
    edit: impl FnOnce(&T, Option<&str>) -> io::Result<Change>,
) -> io::Result<T> {
    if !path.is_absolute() {
        return Err(invalid());
    }
    let parent = path.parent().ok_or_else(invalid)?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(invalid)?;
    let backup = format!(".{name}.undo");
    // New directories are private. Never chmod a pre-existing XDG root.
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)?;
    let dir = DirectoryLock::acquire(open_dir(parent)?)?;
    let root = anchored(&dir);
    let current = Image::read(&root.join(name), limit)?;
    let raw = current.as_ref().map(|v| v.text.as_str());
    let before = parse(raw)?;
    let change = edit(&before, raw)?;
    if matches!(change, Change::Keep) {
        return Ok(before);
    }

    // JSON escaping a control character can take six bytes. Bound even a
    // malicious backup before allocating a previous record from its contents.
    let bound = limit.saturating_mul(6).saturating_add(1024);
    let saved = Image::read(&root.join(&backup), bound)?;
    let next = match change {
        Change::Keep => return Ok(before),
        Change::Write(text) => Some(private(text)),
        Change::Undo => {
            let old = saved.as_ref().ok_or(ErrorKind::NotFound)?;
            if old.mode != 0o600 {
                return Err(ErrorKind::PermissionDenied.into());
            }
            let snapshot: Snapshot = serde_json::from_str(&old.text).map_err(|_| invalid())?;
            if snapshot.filename != name
                || snapshot.after != digest(&current)
                || current.as_ref().is_some_and(|v| v.mode != 0o600)
            {
                return Err(ErrorKind::AlreadyExists.into());
            }
            snapshot.before.map(private)
        }
    };
    if let Some(next) = &next {
        next.validate(limit)?;
    }
    let result = parse(next.as_ref().map(|v| v.text.as_str()))?;
    if current == next {
        return Ok(result);
    }
    let reversal = Snapshot {
        filename: name.to_owned(),
        before: raw.map(str::to_owned),
        after: digest(&next),
    };
    let snapshot = Some(private(
        serde_json::to_string(&reversal).map_err(|_| invalid())?,
    ));
    if !same_dir(&dir, parent)? {
        return Err(ErrorKind::AlreadyExists.into());
    }
    replace(&dir, &backup, bound, &saved, &snapshot)?;
    let publish = || {
        if !same_dir(&dir, parent)? {
            return Err(ErrorKind::AlreadyExists.into());
        }
        replace(&dir, name, limit, &current, &next)
    };
    if let Err(error) = publish() {
        // A rejected compare-and-swap must not consume the previous undo.
        // Restore only our own snapshot and only if the target is still old.
        if Image::read(&root.join(name), limit).is_ok_and(|seen| seen == current) {
            let _ = replace(&dir, &backup, bound, &snapshot, &saved);
        }
        return Err(error);
    }
    Ok(result)
}
