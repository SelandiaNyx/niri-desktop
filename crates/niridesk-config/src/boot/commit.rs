//! Compare the complete approved menu after authentication, stage a
//! private receipt, and repeat cheap identity checks at dispatch. A
//! command failure, missing variable or ambiguous readback never becomes
//! success and never triggers an unrequested second firmware write.

use super::{Checked, Image, Issue, Request, SCOPE, observe};
use crate::{
    history::History,
    proof::{Operation, is_token},
};
use niridesk_fs::transaction::Directory;
use std::io::{self, ErrorKind};

pub fn backup(image: &Image, seal: &str) -> String {
    format!("{}\n{}", seal, image.saved().unwrap_or_default())
}

/// None (outer) means damaged receipt. Some((seal,None)) is the exact
/// inverse of creating LoaderEntryDefault when the file supplied a
/// verified, known default.
pub fn decode_backup<'a>(image: &Image, raw: &'a str) -> Option<(&'a str, Option<&'a str>)> {
    let (seal, original) = raw.split_once('\n')?;
    let previous = (!original.is_empty()).then_some(original);
    if !is_token(seal) || previous == image.saved() || image.resolve(previous).is_none() {
        return None;
    }
    Some((seal, previous))
}

fn stale() -> io::Error {
    ErrorKind::AlreadyExists.into()
}
fn uncertain() -> io::Error {
    io::Error::other("firmware change unconfirmed")
}

/// The administrator passes only its fixed bootctl writer. The destination
/// is re-derived here from the loaded images, never accepted from argv.
pub fn publish(
    dir: &Directory,
    actor: u32,
    request: &Request,
    change: fn(Option<&str>) -> io::Result<()>,
) -> io::Result<String> {
    commit(dir, actor, request, observe, Image::seal, change)
}

fn commit(
    dir: &Directory,
    actor: u32,
    request: &Request,
    mut read: impl FnMut() -> Checked<Image>,
    mut seal: impl FnMut(&Image) -> Result<String, Issue>,
    change: impl FnOnce(Option<&str>) -> io::Result<()>,
) -> io::Result<String> {
    if !request.timely(Request::tick()) {
        return Err(stale());
    }
    dir.require_private()?;
    let history = History::begin(dir, SCOPE, actor, &request.base)?;
    let current = read().map_err(|_| stale())?;
    let prior = match request.operation {
        Operation::Save => None,
        Operation::Undo => {
            let undo = history.undo(&request.nonce).map_err(|_| stale())?;
            let (asset, old) =
                decode_backup(&current, undo.original().ok_or_else(stale)?).ok_or_else(stale)?;
            if asset != request.seal {
                return Err(stale());
            }
            old
        }
    };
    let target = request.target(&current, prior).ok_or_else(stale)?;
    if seal(&current).map_err(|_| stale())? != request.seal {
        return Err(stale());
    }
    let original = backup(&current, &request.seal);
    let prepared = history.prepare(request.operation, &request.nonce, Some(&original))?;
    dir.verify()?;
    if read().map_err(|_| stale())? != current || !request.timely(Request::tick()) {
        return Err(stale());
    }
    let response = change(target);
    let actual = read().map_err(|_| uncertain())?;
    if response.is_err()
        || !current.confirms(&actual, target)
        || seal(&actual).map_err(|_| uncertain())? != request.seal
        || read().map_err(|_| uncertain())? != actual
    {
        return Err(uncertain());
    }
    let installed = actual.version();
    // Once the firmware has been touched no error may be reported as a
    // precondition rejection, even if a competing actor replaced a receipt.
    dir.verify().map_err(|_| uncertain())?;
    prepared.complete(&installed).map_err(|_| uncertain())?;
    Ok(installed)
}

#[cfg(test)]
#[path = "commit_tests.rs"]
mod tests;
