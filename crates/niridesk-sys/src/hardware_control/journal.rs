//! Per-user runtime receipts for hardware settings. USB, battery, CPU and platform
//! records share directory checks but use distinct roots. A user-side
//! receipt is only a hint. The administrator separately verifies its
//! root-owned journal, nonce and the current device before restoring.

use crate::fs_safe::{effective_uid, transaction::Directory};
use niridesk_config::history::{self, Receipt};
use std::{
    io::{self, ErrorKind},
    path::{Path, PathBuf},
};

#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Container,
    Usb,
    Charge,
    Platform,
    Cpu,
}

#[derive(Clone)]
pub(crate) struct Session {
    root: PathBuf,
    kind: Kind,
    identity: (u64, u64),
}

impl Session {
    pub(crate) fn open(kind: Kind) -> io::Result<Self> {
        let path = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(format!("/run/user/{}", effective_uid())));
        Self::at(path, kind)
    }
    pub(crate) fn at(root: PathBuf, kind: Kind) -> io::Result<Self> {
        let dir = Directory::open(&root, effective_uid())?;
        dir.require_private()?;
        Ok(Self {
            root,
            kind,
            identity: dir.identity()?,
        })
    }
    pub(crate) fn journal(&self, scope: &str, create: bool) -> io::Result<Directory> {
        let root = Directory::open(&self.root, effective_uid())?;
        root.require_private()?;
        if root.identity()? != self.identity {
            return Err(ErrorKind::AlreadyExists.into());
        }
        root.child("niridesk".as_ref(), create, true)?
            .child(
                match self.kind {
                    Kind::Container => "container-cpu",
                    Kind::Usb => "usb",
                    Kind::Charge => "charge",
                    Kind::Platform => "platform",
                    Kind::Cpu => "cpu",
                }
                .as_ref(),
                create,
                true,
            )?
            .child(scope.as_ref(), create, true)
    }
    pub(crate) fn latest(&self, scope: &str, version: &str) -> io::Result<Option<Receipt>> {
        let dir = match self.journal(scope, false) {
            Ok(dir) => dir,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        history::latest(&dir, scope, effective_uid(), version)
    }
}

pub(super) const LEGACY_LIMIT: usize = 128 * 1024;
/// Reject non-public files and aliases before reading any bytes. Never
/// expose the old source text, secrets or helper errors to the card.
pub(super) fn read_legacy(etc: &Directory, gid: u32, relative: &str) -> io::Result<Option<String>> {
    let path = Path::new(relative);
    let stamp = match etc.public_stamp(path, gid, LEGACY_LIMIT) {
        Ok(stamp) => stamp,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut parent = etc.reopen()?;
    for part in path.parent().ok_or(ErrorKind::InvalidInput)?.iter() {
        parent = parent.child(part, false, false)?;
    }
    let image = parent
        .read(
            path.file_name().ok_or(ErrorKind::InvalidInput)?,
            LEGACY_LIMIT,
        )?
        .ok_or(ErrorKind::NotFound)?;
    parent.verify()?;
    etc.verify()?;
    if image.stamp != stamp || etc.public_stamp(path, gid, LEGACY_LIMIT)? != stamp {
        return Err(ErrorKind::AlreadyExists.into());
    }
    String::from_utf8(image.data)
        .map(Some)
        .map_err(|_| ErrorKind::InvalidData.into())
}
