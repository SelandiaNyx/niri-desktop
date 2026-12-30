//! One file per confirmation. Keep an independent receipt per profile, and
//! use the same directory lock as the normal preference or KDL editor.
//! A failed step cannot revert, delete or overwrite an unrelated profile.

use super::{
    super::{PortableScope, profile::LIMIT},
    location::{Anchor, Archive, Target, stale},
};
use crate::fs_safe::{effective_uid, transaction::Directory};
use niridesk_config::{
    history::{self, History, Receipt},
    proof::{self, Operation},
};
use std::{
    ffi::OsStr,
    io::{self, ErrorKind},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

fn store(dir: &Directory, scope: PortableScope, create: bool) -> io::Result<Directory> {
    let leaf = Path::new(scope.archive())
        .file_name()
        .ok_or(ErrorKind::InvalidData)?;
    dir.child(OsStr::new("portable-history"), create, true)?
        .child(leaf, create, true)
}

pub(super) fn last(root: &Anchor, target: &Target) -> io::Result<Option<Receipt>> {
    let dir = match root
        .open(false)
        .and_then(|d| store(&d, target.scope, false))
    {
        Ok(dir) => dir,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    history::latest(&dir, &target.key, effective_uid(), &target.version)
}

pub(super) struct Change {
    pub target: Target,
    pub root: Anchor,
    pub next: Option<String>,
    pub receipt: Option<Receipt>,
}

impl Change {
    pub(super) async fn validate(&self) -> io::Result<()> {
        if let Some(tree) = &self.target.tree {
            tree.validate(
                self.target.scope.kdl_path().ok_or_else(stale)?,
                self.next.clone().ok_or_else(stale)?,
            )
            .await?;
        }
        Ok(())
    }

    pub(super) fn publish(
        &self,
        source: Option<&Archive>,
        cancelled: &AtomicBool,
    ) -> io::Result<()> {
        let active = || {
            if cancelled.load(Ordering::Acquire) {
                Err(io::Error::from(ErrorKind::Interrupted))
            } else {
                Ok(())
            }
        };
        active()?;
        let t = &self.target;
        if let Some(bundle) = source {
            bundle.check()?;
        }
        // Importing an included KDL leaf while a display preview is
        // pending would cause an unrelated compositor reload. Only those
        // changes participate in the installation lock.
        let niri = t
            .tree
            .as_ref()
            .map(|tree| Directory::open(tree.canonical(), effective_uid()))
            .transpose()?;
        let _root_lock = niri.as_ref().map(Directory::lock).transpose()?;
        let saving = self.receipt.is_none();
        if saving != source.is_some() {
            return Err(stale());
        }
        // The state root and a new JSON destination may be the same missing
        // directory. Opening that directory just once keeps the review anchored.
        let shared = self.root == t.parent;
        let (dir, root) = if shared {
            let root = self.root.open(saving)?;
            let dir = root.reopen()?;
            t.verify(&dir, t.before.as_ref())?;
            (dir, root)
        } else {
            let dir = t.parent.open(false)?;
            // Do not even initialize the private history tree if a reviewed
            // Niri include or terminal setting has changed in the meantime.
            t.verify(&dir, t.before.as_ref())?;
            (dir, self.root.open(saving)?)
        };
        let history_dir = store(&root, t.scope, saving)?;
        let history = History::begin(&history_dir, &t.key, effective_uid(), &t.version)?;
        let lock = dir.lock()?;
        t.verify(&dir, t.before.as_ref())?;
        root.verify()?;
        let (op, nonce) = match &self.receipt {
            Some(receipt) if history.undo(receipt.nonce())? == receipt => {
                (Operation::Undo, receipt.nonce().to_owned())
            }
            Some(_) => return Err(stale()),
            None => (Operation::Save, proof::new_nonce()?),
        };
        active()?;
        let prepared = history.prepare(op, &nonce, t.text()?)?;
        let mode = t.before.as_ref().map_or(0o600, |s| s.stamp.mode);
        let installed = lock.replace(
            t.name()?,
            LIMIT,
            t.before.as_ref(),
            self.next.as_ref().map(|v| (v.as_bytes(), mode)),
            |image| {
                // Failure before receipt publication delegates rollback solely
                // to Lock::replace. No blind writes in an error branch.
                if let Some(bundle) = source {
                    bundle.check()?;
                }
                t.verify(&dir, image)?;
                root.verify()?;
                active()?;
                prepared.complete(&proof::version(&t.key, image))
            },
        )?;
        t.verify(&dir, installed.as_ref())?;
        let latest = history::latest(
            &history_dir,
            &t.key,
            effective_uid(),
            &proof::version(&t.key, installed.as_ref()),
        )?;
        if saving
            && latest.is_none_or(|r| r.nonce() != nonce || r.original() != t.text().ok().flatten())
        {
            return Err(stale());
        }
        Ok(())
    }
}
