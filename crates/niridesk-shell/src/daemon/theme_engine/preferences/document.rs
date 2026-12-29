//! Worker-only storage for the three approved JSON preferences. Stage the
//! original through the shared configuration journal before touching the
//! document. A receipt only becomes usable after exact target readback.
//! Keep the same lock order as Studio (journal then target directory).

use std::ffi::OsStr;
use std::io::{self, ErrorKind};
use std::path::Path;

use niridesk_config::history::History;
use niridesk_config::proof::{self, Operation};
use niridesk_sys::fs_safe::{effective_uid, transaction::Directory};

use super::Edits;

pub(super) const LIMIT: usize = 256 * 1024;
const HISTORY: &str = "preference-history";

pub(super) fn persist(root: &Path, edits: Edits) -> io::Result<()> {
    if edits.target == super::patch::File::Language {
        let (before, after) = edits.language_edit()?;
        niridesk_sys::LanguageDocument::open_in(root)?.set_locale(before, after)?;
        return Ok(());
    }
    let uid = effective_uid();
    let dir = Directory::open(root, uid)?;
    let file = edits.target.name();
    let name = OsStr::new(file);
    let current = dir.read(name, LIMIT)?;
    let original = current
        .as_ref()
        .map(|s| std::str::from_utf8(&s.data))
        .transpose()
        .map_err(|_| ErrorKind::InvalidData)?;
    let Some(bytes) = edits.render(original.unwrap_or("{}").as_bytes())? else {
        return Ok(());
    };
    if bytes.len() > LIMIT {
        return Err(ErrorKind::FileTooLarge.into());
    }

    let scope = proof::scope_key(file, &root.join(file));
    let base = proof::version(&scope, current.as_ref());
    let store = dir
        .child(OsStr::new(HISTORY), true, true)?
        .child(name, true, true)?;
    let history = History::begin(&store, &scope, uid, &base)?;
    let lock = dir.lock()?;
    // If another editor won before both locks were acquired, leave its
    // history alone. replace() also checks the pinned path at exchange time.
    if dir.read(name, LIMIT)? != current {
        return Err(ErrorKind::AlreadyExists.into());
    }
    let prepared = history.prepare(Operation::Save, &proof::new_nonce()?, original)?;
    let mode = current.as_ref().map_or(0o600, |s| s.stamp.mode);
    lock.replace(
        name,
        LIMIT,
        current.as_ref(),
        Some((&bytes, mode)),
        |next| prepared.complete(&proof::version(&scope, next)),
    )?;
    Ok(())
}
