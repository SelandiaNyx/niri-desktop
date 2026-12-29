//! Shared commit boundary for typed, one-shot kernel settings. The
//! operations supply exact observations, including device identity. There
//! is no kernel compare-exchange for these virtual files. A third value
//! could come from another power manager and must never be overwritten.

use niridesk_fs::transaction::Directory;
use std::{
    io::{self, ErrorKind},
    path::Path,
};

pub(super) fn invalid() -> io::Error {
    ErrorKind::InvalidData.into()
}
pub(super) fn changed() -> io::Error {
    ErrorKind::AlreadyExists.into()
}
fn uncertain() -> io::Error {
    ErrorKind::Other.into()
}

pub(super) fn journal(scope: &str) -> io::Result<Directory> {
    Directory::open(Path::new("/"), 0)?
        .child("run".as_ref(), false, false)?
        .child("niridesk-config".as_ref(), true, true)?
        .child(scope.as_ref(), true, true)
}

pub(super) fn commit<T: Eq>(
    old: &T,
    next: &T,
    observe: impl Fn() -> io::Result<T>,
    change: impl Fn(&T, &T) -> io::Result<()>,
    finish: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    if observe().as_ref().ok() != Some(old) {
        return Err(changed());
    }
    if let Err(error) = change(old, next) {
        // A short write or a late firmware error gives no proof that we
        // own the observed state. Never attempt a speculative inverse.
        return Err(if observe().as_ref().ok() == Some(old) {
            error
        } else {
            uncertain()
        });
    }
    match observe() {
        Ok(actual) if actual == *next => (),
        Ok(actual) if actual == *old => return Err(changed()),
        // Includes rounded percentages, unplug, a policy changed by
        // another writer, or a loss of evidence. Do not retry silently.
        _ => return Err(uncertain()),
    }
    if let Err(error) = finish() {
        // Only a verified accepted write, still unchanged after a journal
        // failure, is compensatable. Verify the restoration as well.
        let actual = observe().map_err(|_| uncertain())?;
        if actual == *old {
            return Err(error);
        }
        if actual != *next || change(next, old).is_err() || observe().as_ref().ok() != Some(old) {
            return Err(uncertain());
        }
        return Err(error);
    }
    Ok(())
}
