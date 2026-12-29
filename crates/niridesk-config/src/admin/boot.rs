//! Dedicated boot-v1 command. Polkit validates the caller. The request
//! contains only digests, a bounded age and an operation. The existing
//! empty commit frame is mandatory before any privileged observation.

mod command;

use niridesk_config::{
    boot::{self, Request},
    proof::Operation,
};
use niridesk_fs::transaction::Directory;
use std::{io, path::Path};

pub(super) fn apply(args: &[String], actor: u32) -> io::Result<()> {
    let request = Request::parse(args).ok_or(io::ErrorKind::InvalidInput)?;
    if super::channel::receive_parts(Operation::Undo, 0)?.is_some() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let state = Directory::open(Path::new("/"), 0)?
        .child("run".as_ref(), false, false)?
        .child("niridesk-config".as_ref(), true, true)?
        .child(boot::SCOPE.as_ref(), true, true)?;
    let installed = boot::publish(&state, actor, &request, command::write)?;
    super::channel::confirm(&installed)
}
