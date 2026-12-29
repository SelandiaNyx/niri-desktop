//! One reversible change per domain. A private, synced preimage is required
//! before publication. Only a separately committed receipt tied to the exact
//! installed file makes Undo available. An interrupted preparation, ambiguous
//! legacy backup, or a failed authorization never becomes a replay source.
//! Privileged and user journals are independent. The privileged helper never
//! opens or trusts a file in the user's directory.

use std::ffi::OsStr;
use std::io::{self, ErrorKind};

use niridesk_fs::transaction::{Directory, Lock, Snapshot};
use serde::{Deserialize, Serialize};

use crate::proof::{self, Operation};

const ORIGINAL_LIMIT: usize = 512 * 1024;
// Worst case for JSON string escaping plus a small fixed schema.
const LIMIT: usize = 6 * ORIGINAL_LIMIT + 4096;
const PENDING: &str = "prepared.json";
const LATEST: &str = "latest.json";

fn invalid() -> io::Error {
    io::Error::new(
        ErrorKind::InvalidData,
        "invalid or unrelated configuration receipt",
    )
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    schema: u8,
    actor: u32,
    scope: String,
    nonce: String,
    original: Option<String>,
    installed: String,
}

impl Receipt {
    pub fn original(&self) -> Option<&str> {
        self.original.as_deref()
    }
    pub fn nonce(&self) -> &str {
        &self.nonce
    }
}

fn checked_read(dir: &Directory, name: &str) -> io::Result<Option<Snapshot>> {
    dir.require_private()?;
    let file = dir.read(OsStr::new(name), LIMIT)?;
    if file.as_ref().is_some_and(|s| s.stamp.mode != 0o600) {
        return Err(invalid());
    }
    Ok(file)
}

fn decode(
    image: Option<&Snapshot>,
    scope: &str,
    actor: u32,
    current: &str,
) -> io::Result<Option<Receipt>> {
    let Some(file) = image else { return Ok(None) };
    let record: Receipt = serde_json::from_slice(&file.data).map_err(|_| invalid())?;
    if record.schema != 1
        || !proof::is_token(&record.nonce)
        || !proof::is_token(&record.installed)
        || record
            .original()
            .is_some_and(|text| text.len() > ORIGINAL_LIMIT || text.contains('\0'))
    {
        return Err(invalid());
    }
    // A stale receipt is expected after manual editing or a different user's
    // change. It never authorizes undo and need not prevent a new preview.
    Ok(
        (record.actor == actor && record.scope == scope && record.installed == current)
            .then_some(record),
    )
}

pub fn latest(
    dir: &Directory,
    scope: &str,
    actor: u32,
    current: &str,
) -> io::Result<Option<Receipt>> {
    decode(checked_read(dir, LATEST)?.as_ref(), scope, actor, current)
}

/// The caller holds this lock through authorization and readback. It only
/// serializes Studio changes to this domain. Other applications are free to
/// edit the config and are detected by independent file version checks.
pub struct History<'a> {
    dir: &'a Directory,
    lock: Lock<'a>,
    prior: Option<Snapshot>,
    current: Option<Receipt>,
    scope: String,
    actor: u32,
    base: String,
}

impl<'a> History<'a> {
    pub fn begin(dir: &'a Directory, scope: &str, actor: u32, base: &str) -> io::Result<Self> {
        if !proof::is_token(base) || scope.is_empty() || scope.len() > 128 {
            return Err(invalid());
        }
        let lock = dir.lock()?;
        let prior = checked_read(dir, LATEST)?;
        let current = decode(prior.as_ref(), scope, actor, base)?;
        Ok(Self {
            dir,
            lock,
            prior,
            current,
            scope: scope.to_owned(),
            actor,
            base: base.to_owned(),
        })
    }

    pub fn undo(&self, nonce: &str) -> io::Result<&Receipt> {
        self.current
            .as_ref()
            .filter(|r| r.nonce() == nonce)
            .ok_or_else(invalid)
    }

    /// This is written *before* both saves and undo. It deliberately has no
    /// installed version and can never pass the successful-save check.
    pub fn prepare(
        self,
        operation: Operation,
        nonce: &str,
        original: Option<&str>,
    ) -> io::Result<Prepared<'a>> {
        if !proof::is_token(nonce)
            || original.is_some_and(|s| s.len() > ORIGINAL_LIMIT || s.contains('\0'))
        {
            return Err(invalid());
        }
        if operation == Operation::Undo {
            self.undo(nonce)?;
        }
        let before = Receipt {
            schema: 1,
            actor: self.actor,
            scope: self.scope.clone(),
            nonce: nonce.to_owned(),
            original: original.map(str::to_owned),
            installed: String::new(),
        };
        let saved = serde_json::to_vec(&before).map_err(|_| invalid())?;
        let previous = checked_read(self.dir, PENDING)?;
        self.lock.replace(
            OsStr::new(PENDING),
            LIMIT,
            previous.as_ref(),
            Some((&saved, 0o600)),
            |_| Ok(()),
        )?;
        Ok(Prepared {
            history: self,
            operation,
            before,
        })
    }
}

pub struct Prepared<'a> {
    history: History<'a>,
    before: Receipt,
    operation: Operation,
}

impl Prepared<'_> {
    /// Commit this inside the target's exchange callback. If a receipt
    /// cannot be recorded, the old inode can still be moved back into place.
    pub fn complete(mut self, installed: &str) -> io::Result<()> {
        if !proof::is_token(installed) || self.history.base == installed {
            return Err(invalid());
        }
        let verified = checked_read(self.history.dir, PENDING)?.ok_or_else(invalid)?;
        if serde_json::from_slice::<Receipt>(&verified.data).map_err(|_| invalid())? != self.before
        {
            return Err(invalid());
        }
        self.before.installed = installed.to_owned();
        let saved = serde_json::to_vec(&self.before).map_err(|_| invalid())?;
        // A successful undo consumes the previous receipt. It never silently
        // arms a redo, and the pre-undo bytes remain in the private backup.
        let desired = (self.operation == Operation::Save).then_some((saved.as_slice(), 0o600));
        self.history.lock.replace(
            OsStr::new(LATEST),
            LIMIT,
            self.history.prior.as_ref(),
            desired,
            |_| Ok(()),
        )?;
        Ok(())
    }
}
