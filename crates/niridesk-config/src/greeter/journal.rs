//! A two-phase binary snapshot for the single greeter image. Root and user
//! hold independent 0700 directories and never open each other's history.
//! Existing BMP files, even conforming ones, are protected unless the
//! installed inode, bytes and actor match the last successful receipt.
//! The text configuration journal deliberately keeps its smaller limit.

use super::{Bitmap, LIMIT, Request, changed, content, inspect, invalid, version};
use crate::proof::{self, Operation};
use niridesk_fs::transaction::{Directory, Lock, Snapshot};
use std::io::{self, ErrorKind};

const PREPARED: &str = "prepared.bin";
const LATEST: &str = "latest.bin";
const MAGIC: &[u8] = b"NDGB\x01";
const HEADER: usize = 5 + 4 + 1 + 64 * 3;
const BOUND: usize = HEADER + LIMIT;

fn private(dir: &Directory, name: &str) -> io::Result<Option<Snapshot>> {
    dir.require_private()?;
    let file = dir.read(name.as_ref(), BOUND)?;
    if file.as_ref().is_some_and(|f| f.stamp.mode != 0o600) {
        return Err(ErrorKind::PermissionDenied.into());
    }
    Ok(file)
}

#[derive(Clone, PartialEq, Eq)]
pub struct Inverse {
    pub nonce: String,
    pub image: Option<Bitmap>,
}

fn token(data: &[u8]) -> io::Result<&str> {
    std::str::from_utf8(data)
        .ok()
        .filter(|s| proof::is_token(s))
        .ok_or_else(invalid)
}

fn recover(
    record: Option<&Snapshot>,
    actor: u32,
    current: Option<&Snapshot>,
) -> io::Result<Option<Inverse>> {
    let Some(file) = current else { return Ok(None) };
    let bytes = &record.ok_or_else(changed)?.data;
    if bytes.len() < HEADER
        || !bytes.starts_with(MAGIC)
        || bytes[5..9] != actor.to_le_bytes()
        || token(&bytes[74..138])? != version(Some(file))
    {
        return Err(changed());
    }
    let nonce = token(&bytes[10..74])?;
    let original = match &bytes[HEADER..] {
        [] => None,
        data => Some(Bitmap::parse(data.to_vec())?),
    };
    if token(&bytes[138..HEADER])? != content(original.as_ref()) {
        return Err(invalid());
    }
    match bytes[9] {
        b'S' => Ok(Some(Inverse {
            nonce: nonce.to_owned(),
            image: original,
        })),
        // Keep ownership after a restore so this actor can publish again.
        // An Undo receipt never authorizes an implicit redo.
        b'U' if original.is_none() => Ok(None),
        _ => Err(invalid()),
    }
}

fn encode(actor: u32, req: &Request, installed: &str, original: Option<&[u8]>) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(HEADER + original.map_or(0, <[u8]>::len));
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&actor.to_le_bytes());
    bytes.push(match req.operation {
        Operation::Save => b'S',
        Operation::Undo => b'U',
    });
    bytes.extend_from_slice(req.nonce.as_bytes());
    bytes.extend_from_slice(installed.as_bytes());
    bytes.extend_from_slice(proof::content_bytes(super::VERSION, original).as_bytes());
    bytes.extend_from_slice(original.unwrap_or_default());
    bytes
}

/// With no managed version, caller may create only when the file is absent.
pub fn latest(
    dir: &Directory,
    actor: u32,
    current: Option<&Snapshot>,
) -> io::Result<Option<Inverse>> {
    recover(private(dir, LATEST)?.as_ref(), actor, current)
}

pub struct History<'a> {
    dir: &'a Directory,
    lock: Lock<'a>,
    prior: Option<Snapshot>,
    actor: u32,
    base: String,
    inverse: Option<Inverse>,
}

impl<'a> History<'a> {
    pub fn begin(dir: &'a Directory, actor: u32, current: Option<&Snapshot>) -> io::Result<Self> {
        let lock = dir.lock()?;
        let prior = private(dir, LATEST)?;
        let inverse = recover(prior.as_ref(), actor, current)?;
        Ok(Self {
            dir,
            lock,
            prior,
            actor,
            base: version(current),
            inverse,
        })
    }

    /// Validate the complete operation before creating even a private backup.
    /// The original is the actual file read by this side, never caller data.
    pub fn prepare(
        self,
        request: &Request,
        current: Option<&Snapshot>,
        body: Option<Bitmap>,
    ) -> io::Result<Prepared<'a>> {
        if Request::parse(&request.arguments()).as_ref() != Some(request)
            || self.base != request.base
            || self.base != version(current)
        {
            return Err(changed());
        }
        let desired = match (request.operation, body) {
            (Operation::Save, Some(image)) => Some(image),
            (Operation::Undo, None) => self
                .inverse
                .as_ref()
                .filter(|v| v.nonce == request.nonce)
                .ok_or_else(changed)?
                .image
                .clone(),
            _ => return Err(invalid()),
        };
        let original = current.map(|s| s.data.as_slice());
        if let Some(data) = original {
            inspect(data)?;
        }
        if original == desired.as_ref().map(Bitmap::bytes)
            || content(desired.as_ref()) != request.desired
        {
            return Err(changed());
        }
        // The pending marker can never pass the installed-token parser.
        let staged = encode(self.actor, request, &"-".repeat(64), original);
        let before = private(self.dir, PREPARED)?;
        self.lock.replace(
            PREPARED.as_ref(),
            BOUND,
            before.as_ref(),
            Some((&staged, 0o600)),
            |_| Ok(()),
        )?;
        Ok(Prepared {
            history: self,
            request: request.clone(),
            staged,
            desired,
        })
    }
}

pub struct Prepared<'a> {
    history: History<'a>,
    request: Request,
    staged: Vec<u8>,
    desired: Option<Bitmap>,
}

/// Recheck host-side receipts after the interactive authorization delay.
/// Keep a pinned directory and digests only, never an open backup path
/// supplied by the user or an additional copy of a multi-megabyte image.
pub struct Witness {
    dir: Directory,
    prior: String,
    staged: String,
}

impl Witness {
    pub fn verify(&self) -> bool {
        self.dir.verify().is_ok()
            && private(&self.dir, LATEST).is_ok_and(|v| version(v.as_ref()) == self.prior)
            && private(&self.dir, PREPARED).is_ok_and(|v| version(v.as_ref()) == self.staged)
    }
}

impl Prepared<'_> {
    pub fn witness(&self) -> io::Result<Witness> {
        let dir = self.history.dir.reopen()?;
        let staged = private(&dir, PREPARED)?.ok_or_else(changed)?;
        if staged.data != self.staged {
            return Err(changed());
        }
        Ok(Witness {
            dir,
            prior: version(self.history.prior.as_ref()),
            staged: version(Some(&staged)),
        })
    }

    pub fn desired(&self) -> Option<&Bitmap> {
        self.desired.as_ref()
    }

    /// Called inside the public exchange callback on the privileged side,
    /// so a failed journal write still restores the previous inode.
    pub fn complete(mut self, installed: Option<&Snapshot>) -> io::Result<String> {
        let value = version(installed);
        let history = self.history;
        if installed.map(|v| v.data.as_slice()) != self.desired.as_ref().map(Bitmap::bytes)
            || history.base == value
            || private(history.dir, PREPARED)?.ok_or_else(changed)?.data != self.staged
        {
            return Err(changed());
        }
        let receipt = if self.request.operation == Operation::Save {
            self.staged[74..138].copy_from_slice(value.as_bytes());
            self.staged
        } else {
            encode(history.actor, &self.request, &value, None)
        };
        history.lock.replace(
            LATEST.as_ref(),
            BOUND,
            history.prior.as_ref(),
            Some((&receipt, 0o600)),
            |_| Ok(()),
        )?;
        Ok(value)
    }
}
