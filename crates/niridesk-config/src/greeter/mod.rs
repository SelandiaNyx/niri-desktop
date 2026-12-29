//! Public fallback for the unprivileged login screen. Only the fixed BMP
//! can be published. Existing higher-priority settings and the old /usr
//! fallback are never edited. Neither the desktop nor the root-side
//! protocol conveys an image source path, filename or shell command.

mod journal;
mod pixels;
#[cfg(test)]
mod tests;

pub use journal::{History, Inverse, Witness, latest};
pub use pixels::{Bitmap, LIMIT, MAX_EDGE, MAX_PIXELS, Size, inspect};

use crate::proof::{self, Operation};
use niridesk_fs::transaction::{Directory, Snapshot};
use std::{
    io::{self, ErrorKind},
    path::Path,
};

pub const VERSION: &str = "greeter-v1";
pub const PATH: &str = "/etc/niridesk-greeter/wallpaper.bmp";
pub const DIR: &str = "niridesk-greeter";
pub const NAME: &str = "wallpaper.bmp";

fn invalid() -> io::Error {
    ErrorKind::InvalidData.into()
}
fn changed() -> io::Error {
    ErrorKind::AlreadyExists.into()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub operation: Operation,
    pub base: String,
    pub desired: String,
    pub nonce: String,
}

impl Request {
    pub fn arguments(&self) -> [String; 5] {
        [
            VERSION.into(),
            match self.operation {
                Operation::Save => "save",
                Operation::Undo => "undo",
            }
            .into(),
            self.base.clone(),
            self.desired.clone(),
            self.nonce.clone(),
        ]
    }

    pub fn parse(args: &[String]) -> Option<Self> {
        let [version, op, base, desired, nonce] = args else {
            return None;
        };
        if version != VERSION || ![base, desired, nonce].iter().all(|s| proof::is_token(s)) {
            return None;
        }
        Some(Self {
            operation: match op.as_str() {
                "save" => Operation::Save,
                "undo" => Operation::Undo,
                _ => return None,
            },
            base: base.clone(),
            desired: desired.clone(),
            nonce: nonce.clone(),
        })
    }
}

pub fn version(file: Option<&Snapshot>) -> String {
    proof::version(VERSION, file)
}

pub fn content(image: Option<&Bitmap>) -> String {
    proof::content_bytes(VERSION, image.map(Bitmap::bytes))
}

/// Use O_PATH before reading. This rules out devices, FIFOs, hard links,
/// symlinks and mount crossings below /etc, even a bind-mounted directory
/// with a missing leaf. Do not normalize or replace a hand-authored image.
pub fn read_public(etc: &Directory, gid: u32) -> io::Result<Option<Snapshot>> {
    let relative = Path::new(PATH)
        .strip_prefix("/etc")
        .map_err(|_| invalid())?;
    let stamp = match etc.public_stamp(relative, gid, LIMIT) {
        Ok(stamp) => stamp,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            // An existing directory must already be trusted. No creation
            // until the root-side request has passed all validations.
            if let Err(e) = etc.child(DIR.as_ref(), false, false)
                && e.kind() != ErrorKind::NotFound
            {
                return Err(e);
            }
            etc.verify()?;
            return Ok(None);
        }
        Err(e) => return Err(e),
    };
    let parent = etc.child(DIR.as_ref(), false, false)?;
    let image = parent.read(NAME.as_ref(), LIMIT)?.ok_or_else(changed)?;
    if image.stamp != stamp || etc.public_stamp(relative, gid, LIMIT)? != stamp {
        return Err(changed());
    }
    inspect(&image.data)?;
    parent.verify()?;
    etc.verify()?;
    Ok(Some(image))
}

/// Avoid claiming a slot already controlled by a named local image. A
/// configured wallpaper from the CLI or state file still wins, by design.
/// The /usr/share fallbacks remain in place for older installations.
pub fn check_peers(etc: &Directory, gid: u32) -> io::Result<()> {
    for stem in ["wallpaper", "greeter-wallpaper", "background"] {
        for ext in ["png", "jpg", "jpeg", "webp", "bmp"] {
            let name = format!("{stem}.{ext}");
            if name == NAME {
                continue;
            }
            let path = Path::new(DIR).join(name);
            match etc.public_stamp(&path, gid, LIMIT) {
                Err(err) if err.kind() == ErrorKind::NotFound => {}
                _ => return Err(changed()),
            }
        }
    }
    etc.verify()
}
