//! One explicit user review of the login screen's public fallback.
//! Opening the card checks only installed executables and file metadata.
//! Selection runs an isolated decoder; publication needs independent
//! authenticated history. No /usr overwrite, service start or login change.

pub mod decoder;
mod frame;
mod review;
mod source;

pub use frame::Frame;
pub use niridesk_config::greeter::{Bitmap, PATH as GREETER_BG_TARGET_PATH, Size};
pub use review::{Review, prepare, undo};
#[cfg(test)]
pub(super) use source::read_source;
pub use source::validate_greeter_wallpaper_source;

use crate::{fs_safe::transaction::Directory, polkit};
use niridesk_config::greeter::{self as bg, LIMIT};
use std::{io::ErrorKind, os::unix::fs::MetadataExt, path::Path};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Issue {
    Source,
    Unsupported,
    Decoder,
    NoGreeter,
    NoHelper,
    Unmanaged,
    OtherImage,
    History,
    NoUndo,
    Unchanged,
    Changed,
    Cancelled,
    Denied,
    Unconfirmed,
}

/// Only availability is reported. A binary on disk says nothing about
/// the configured display manager or an override used at the next login.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status {
    pub greeter: bool,
    pub helper: bool,
    pub decoder: bool,
    pub file: Result<bool, Issue>,
}

#[derive(Clone, PartialEq, Eq)]
struct Program {
    path: &'static str,
    dev: u64,
    ino: u64,
    ctime: i64,
    ns: i64,
}

fn installed() -> Option<Program> {
    for path in [
        "/usr/local/bin/niridesk-greeter",
        "/usr/bin/niridesk-greeter",
    ] {
        let meta = match std::fs::symlink_metadata(path) {
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            other => other.ok()?,
        };
        if !polkit::trusted_executable(Path::new(path)) {
            return None;
        }
        return Some(Program {
            path,
            dev: meta.dev(),
            ino: meta.ino(),
            ctime: meta.ctime(),
            ns: meta.ctime_nsec(),
        });
    }
    None
}

pub fn status() -> Status {
    let value = || {
        let dir = Directory::open(Path::new("/etc"), 0).map_err(|_| Issue::Unmanaged)?;
        let path = Path::new(bg::PATH)
            .strip_prefix("/etc")
            .map_err(|_| Issue::Unmanaged)?;
        match dir.public_stamp(path, 0, LIMIT) {
            Ok(_) => Ok(true),
            Err(e) if e.kind() == ErrorKind::NotFound => {
                bg::check_peers(&dir, 0).map_err(|_| Issue::OtherImage)?;
                Ok(false)
            }
            _ => Err(Issue::Unmanaged),
        }
    };
    Status {
        greeter: installed().is_some(),
        helper: polkit::config_helper_available(),
        decoder: polkit::trusted_executable(Path::new(decoder::BWRAP)),
        file: value(),
    }
}
