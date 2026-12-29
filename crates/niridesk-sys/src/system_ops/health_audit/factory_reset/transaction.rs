//! Multi-document worker transaction. Hold the state and optional layout
//! directory locks, then the separate recovery log. Each atomic exchange
//! verifies the displaced inode and records the installed version before
//! dropping its sibling. Across files we compensate, never claim atomicity.

use super::{
    Change, DESKTOP, FactoryIssue as Issue, FactoryReview, FactoryScope, LIMIT, changed, invalid,
};
use crate::{
    fs_safe::{
        effective_uid,
        transaction::{Directory, Lock, Snapshot},
    },
    preference_document::writable_root,
};
use std::{
    io,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

struct Folder<'a> {
    handle: &'a Directory,
    lock: Lock<'a>,
}

impl<'a> Folder<'a> {
    fn new(handle: &'a Directory) -> io::Result<Self> {
        Ok(Self {
            handle,
            lock: handle.lock()?,
        })
    }

    fn verify(&self, change: &Change, installed: Option<&Snapshot>) -> io::Result<()> {
        self.handle.verify()?;
        if self.handle.identity()? != change.parent
            || self.handle.read(change.scope.leaf(), LIMIT)?.as_ref()
                != Some(installed.unwrap_or(&change.before))
        {
            return Err(changed());
        }
        if let Some(tree) = &change.tree {
            tree.verify(installed.map(|image| (Path::new(DESKTOP), image)))?;
        }
        Ok(())
    }
}

struct Targets<'a> {
    state: Folder<'a>,
    layout: Option<Folder<'a>>,
}

impl Targets<'_> {
    fn folder(&self, change: &Change) -> io::Result<&Folder<'_>> {
        if change.scope == FactoryScope::Layout {
            self.layout.as_ref().ok_or_else(invalid)
        } else {
            Ok(&self.state)
        }
    }

    fn check(&self, changes: &[Change], installed: &[Snapshot]) -> io::Result<()> {
        for (i, change) in changes.iter().enumerate() {
            self.folder(change)?.verify(change, installed.get(i))?;
        }
        Ok(())
    }
}

pub(super) fn commit(
    mut review: FactoryReview,
    cancelled: &AtomicBool,
    progress: impl Fn(usize) -> io::Result<()>,
) -> Result<Vec<FactoryScope>, Issue> {
    if cancelled.load(Ordering::Acquire) {
        return Err(Issue::Cancelled);
    }
    let changes = &review.changes;
    if changes.is_empty() {
        return Err(Issue::NoChanges);
    }
    let uid = effective_uid();
    let state = if let Some(id) = review.state_id {
        let state = Directory::open(&review.state, uid)?;
        if state.identity()? != id {
            return Err(Issue::Changed);
        }
        state
    } else {
        // The only operation eligible without a state directory is a
        // verified layout reset. Create private parents solely for its log.
        if changes.iter().any(|c| c.scope != FactoryScope::Layout) {
            return Err(Issue::Changed);
        }
        writable_root(&review.state, uid)?
    };
    let root = changes
        .iter()
        .find_map(|c| c.tree.as_ref())
        .map(|tree| Directory::open(tree.canonical(), uid))
        .transpose()?;
    let conf = root
        .as_ref()
        .map(|dir| dir.child("conf".as_ref(), false, false))
        .transpose()?;
    let state_folder = Folder::new(&state)?;
    let _root_lock = root.as_ref().map(Directory::lock).transpose()?;
    let targets = Targets {
        state: state_folder,
        layout: conf.as_ref().map(Folder::new).transpose()?,
    };
    targets.check(changes, &[])?;
    let log = &mut review.journal;
    let directory = log.store(&state)?;
    let store = Folder::new(&directory)?;
    log.verify(store.handle)?;
    targets.check(changes, &[])?;
    if cancelled.load(Ordering::Acquire) {
        return Err(Issue::Cancelled);
    }

    let prior = log.value.clone();
    let mut planned = prior.clone();
    planned.begin(changes)?;
    log.save(&store.lock, planned)?;

    // The callback captures the precise installed image while the displaced
    // sibling is still pinned. A later cleanup failure is also recoverable.
    let mut installed = Vec::with_capacity(changes.len());
    let mut uncertain = false;
    let result = (|| -> io::Result<()> {
        for (index, change) in changes.iter().enumerate() {
            progress(index)?;
            log.verify(store.handle)?;
            targets.check(changes, &installed)?;
            let destination = targets.folder(change)?;
            if let Err(error) = destination.lock.replace(
                change.scope.leaf(),
                LIMIT,
                Some(&change.before),
                Some((change.next.as_bytes(), change.before.stamp.mode)),
                |image| {
                    let image = image.ok_or_else(invalid)?;
                    let mut next = log.value.clone();
                    next.installed(review.action, change, image)?;
                    log.save(&store.lock, next)?;
                    installed.push(image.clone());
                    Ok(())
                },
            ) {
                // A rename may have gone through before fsync failed. Without
                // a receipt, never claim that the last target was restored.
                uncertain = installed.len() == index && destination.verify(change, None).is_err();
                return Err(error);
            }
        }
        progress(changes.len())?;
        targets.check(changes, &installed)?;
        let mut final_log = log.value.clone();
        final_log.finish(changes);
        log.save(&store.lock, final_log)?;
        log.verify(store.handle)?;
        targets.check(changes, &installed)
    })();
    if result.is_ok() {
        return Ok(changes.iter().map(|c| c.scope).collect());
    }

    // Never touch a target with no successful receipt. Even if another
    // program replaced it with byte-identical data, it is no longer ours.
    let mut restored = log.value.clone();
    let mut complete = !uncertain;
    for (change, image) in changes.iter().zip(&installed).rev() {
        let attempt = (|| -> io::Result<Snapshot> {
            let folder = targets.folder(change)?;
            folder.verify(change, Some(image))?;
            folder
                .lock
                .replace(
                    change.scope.leaf(),
                    LIMIT,
                    Some(image),
                    Some((&change.before.data, change.before.stamp.mode)),
                    |_| Ok(()),
                )?
                .ok_or_else(invalid)
        })();
        match attempt {
            Ok(snapshot) => restored.compensated(&prior, change, &snapshot),
            Err(_) => complete = false,
        }
    }
    if complete {
        restored.pending = prior.pending.clone();
    }
    if log.save(&store.lock, restored).is_err() || !complete {
        return Err(Issue::Incomplete);
    }
    if installed.is_empty() {
        result.map_err(Issue::from)?;
    }
    Err(Issue::Reverted)
}
