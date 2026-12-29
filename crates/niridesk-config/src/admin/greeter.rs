//! One fixed public login backdrop. Never open a caller path, spawn a
//! converter, interpret a compressed image or change a login session.
//! The only writable targets are the managed BMP and private journal.

use niridesk_config::greeter::{self, Bitmap, DIR, History, LIMIT, NAME, Request};
use niridesk_fs::transaction::Directory;
use std::{
    io::{self, ErrorKind},
    path::Path,
};

pub(super) fn execute(request: &Request, actor: u32, input: Option<Vec<u8>>) -> io::Result<String> {
    let body = input.map(Bitmap::parse).transpose()?;
    let root = Directory::open(Path::new("/"), 0)?;
    let etc = root.child("etc".as_ref(), false, false)?;
    let state = root
        .child("var".as_ref(), false, false)?
        .child("lib".as_ref(), false, false)?
        .child("niridesk-config".as_ref(), true, true)?;
    publish(&etc, &state, 0, request, actor, body)
}

pub(super) fn publish(
    etc: &Directory,
    state: &Directory,
    gid: u32,
    request: &Request,
    actor: u32,
    body: Option<Bitmap>,
) -> io::Result<String> {
    let dir = state.child(greeter::VERSION.as_ref(), true, true)?;
    let current = greeter::read_public(etc, gid)?;
    let history = History::begin(&dir, actor, current.as_ref())?;
    let pending = history.prepare(request, current.as_ref(), body)?;
    let desired = pending.desired().cloned();
    if desired.is_some() {
        greeter::check_peers(etc, gid)?;
    }
    let parent = etc.child(DIR.as_ref(), desired.is_some(), false)?;
    let guard = parent.lock()?;
    if greeter::read_public(etc, gid)? != current {
        return Err(ErrorKind::AlreadyExists.into());
    }
    let after = guard.replace(
        NAME.as_ref(),
        LIMIT,
        current.as_ref(),
        desired.as_ref().map(|image| (image.bytes(), 0o644)),
        |installed| {
            // Re-open from /etc to catch a replaced directory, changed ACL,
            // group, bind mount or leaf before granting future undo.
            if installed.is_some() {
                greeter::check_peers(etc, gid)?;
            }
            if greeter::read_public(etc, gid)?.as_ref() != installed {
                return Err(ErrorKind::AlreadyExists.into());
            }
            pending.complete(installed).map(|_| ())
        },
    )?;
    Ok(greeter::version(after.as_ref()))
}
