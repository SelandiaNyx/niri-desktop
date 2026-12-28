//! Single-file XDG login transactions. The private .niridesk-undo directory is inside
//! the chosen autostart directory, so snapshots never cross profiles or enter a system tree.
//! Only validated desktop IDs select a file. A snapshot cannot supply a destination path.
//! UI, discovery and INI parsing live in separate modules.

use std::fs::{self, File};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::MAX_AUTOSTART_FILE_BYTES;
use super::ini_codec::checked_fields;
use super::io_and_paths::{atomic_write_file, validate_desktop_id};
use crate::fs_safe::{ensure_owned_private_dir, read_string_with_metadata_bounded_strict};
use crate::managed_file::{DirectoryLock, Image, anchored, check_owner, open_dir, same_dir};
use crate::system_ops::SystemOpsError;

const UNDO_DIR: &str = ".niridesk-undo";
// Two complete bounded UTF-8 files plus JSON escapes. Never read an unbounded backup.
const MAX_RECORD_BYTES: usize = 12 * MAX_AUTOSTART_FILE_BYTES + 4096;

#[derive(Serialize, Deserialize)]
struct Change {
    desktop_id: String,
    before: Option<Image>,
    after: Option<Image>,
}

fn conflict() -> SystemOpsError {
    SystemOpsError::Validation("autostart changed since the last operation".into())
}

fn read_image(path: &Path) -> io::Result<Option<Image>> {
    Image::read(path, MAX_AUTOSTART_FILE_BYTES)
}

fn record_path(dir: &File, id: &str) -> PathBuf {
    // Never leave a launchable .desktop file in the backup tree.
    anchored(dir).join(Path::new(id).with_extension("json"))
}

fn read_change(dir: &File, id: &str) -> Result<Change, SystemOpsError> {
    let (meta, raw) =
        read_string_with_metadata_bounded_strict(&record_path(dir, id), MAX_RECORD_BYTES, true)?;
    check_owner(&meta)?;
    if meta.nlink() != 1 || meta.mode() & 0o7777 != 0o600 {
        return Err(conflict());
    }
    let change: Change = serde_json::from_str(&raw)?;
    if change.desktop_id != id || change.before == change.after {
        return Err(conflict());
    }
    if let Some(image) = &change.before {
        if image.mode & !0o755 != 0 || image.mode & 0o400 == 0 {
            return Err(conflict());
        }
        checked_fields(&image.text)?;
    }
    Ok(change)
}

/// An external edit invalidates just this entry's undo button, including across restarts.
pub(super) fn can_undo(user: &Path, id: &str) -> bool {
    let Ok(root) = open_dir(user) else {
        return false;
    };
    let Ok(backups) = open_dir(&anchored(&root).join(UNDO_DIR)) else {
        return false;
    };
    let Ok(change) = read_change(&backups, id) else {
        return false;
    };
    read_image(&anchored(&root).join(id)).is_ok_and(|image| image == change.after)
}

fn lock_user_dir(user: &Path) -> Result<DirectoryLock, SystemOpsError> {
    if !user.is_absolute() {
        return Err(SystemOpsError::Validation(
            "expected absolute autostart directory".into(),
        ));
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(user)?;
    let root = open_dir(user)?;
    // Serialize cooperating Studio instances without ever waiting on a suspended writer.
    Ok(DirectoryLock::acquire(root)?)
}

fn replace(
    root: &File,
    id: &str,
    expected: &Option<Image>,
    desired: &Option<Image>,
) -> Result<(), SystemOpsError> {
    crate::managed_file::replace(root, id, MAX_AUTOSTART_FILE_BYTES, expected, desired).map_err(
        |err| {
            if err.kind() == io::ErrorKind::AlreadyExists {
                conflict()
            } else {
                err.into()
            }
        },
    )
}

/// A missing image represents absence, not an empty desktop file. This lets Undo remove a
/// newly created user file or bring back a previous mask exactly, including its permissions.
pub(super) fn update(
    user: &Path,
    id: &str,
    plan: impl FnOnce(Option<&str>) -> Result<Option<String>, SystemOpsError>,
) -> Result<(), SystemOpsError> {
    validate_desktop_id(id)?;
    let root = lock_user_dir(user)?;
    let before = read_image(&anchored(&root).join(id))?;
    let text = plan(before.as_ref().map(|image| image.text.as_str()))?;
    if let Some(raw) = &text {
        checked_fields(raw)?;
    }
    let after = text.map(|text| Image {
        text,
        mode: before.as_ref().map_or(0o600, |image| image.mode),
    });
    if before == after {
        return Ok(());
    }

    let backup_dir = anchored(&root).join(UNDO_DIR);
    ensure_owned_private_dir(&backup_dir)?;
    let backups = open_dir(&backup_dir)?;
    let change = Change {
        desktop_id: id.to_owned(),
        before,
        after,
    };
    let record = serde_json::to_vec(&change)?;
    atomic_write_file(&record_path(&backups, id), &record, 0o600)?;
    if !same_dir(&root, user)? {
        return Err(conflict());
    }
    replace(&root, id, &change.before, &change.after)
}

pub(super) fn undo(user: &Path, id: &str) -> Result<(), SystemOpsError> {
    validate_desktop_id(id)?;
    let root = lock_user_dir(user)?;
    let backups = open_dir(&anchored(&root).join(UNDO_DIR))?;
    let change = read_change(&backups, id)?;
    if !same_dir(&root, user)? {
        return Err(conflict());
    }
    replace(&root, id, &change.after, &change.before)?;
    // The content comparison already invalidates the record. A cleanup failure cannot turn
    // a successful restoration into a reported failure that invites a second write.
    let _ = fs::remove_file(record_path(&backups, id));
    Ok(())
}
