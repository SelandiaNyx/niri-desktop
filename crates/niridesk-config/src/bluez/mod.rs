//! Identity and exact-delta contract for the public /etc/bluetooth/main.conf.
//! Only the global D-Bus Experimental field is managed, independently of
//! KernelExperimental, pairing data and the current daemon's live state.
//! The service is never started or restarted by this module.

mod document;
mod runtime;
mod service;
pub use document::{Issue, Setting, inspect, line, render, validate_change};
pub use service::{Service, UNIT, VENDOR, standard_search};

use niridesk_fs::transaction::{Directory, Snapshot};
use std::{io, path::Path};

pub const PATH: &str = "/etc/bluetooth/main.conf";
pub const LIMIT: usize = 128 * 1024;

/// Ensure both readers enforce the same exact owner, mode, regular-file
/// status, mount and symlink boundaries before opening potentially private
/// data. Do not allow a missing file to become a creation request.
pub fn read_public(etc: &Directory, gid: u32) -> io::Result<Snapshot> {
    let path = Path::new("bluetooth/main.conf");
    let before = etc.public_stamp(path, gid, LIMIT)?;
    let parent = etc.child("bluetooth".as_ref(), false, false)?;
    let file = parent
        .read("main.conf".as_ref(), LIMIT)?
        .ok_or(io::ErrorKind::NotFound)?;
    parent.verify()?;
    if file.stamp != before || etc.public_stamp(path, gid, LIMIT)? != before {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    etc.verify()?;
    let text = std::str::from_utf8(&file.data).map_err(|_| io::ErrorKind::InvalidData)?;
    inspect(text).map_err(|issue| io::Error::new(io::ErrorKind::InvalidData, issue))?;
    Ok(file)
}

#[cfg(test)]
mod tests;
