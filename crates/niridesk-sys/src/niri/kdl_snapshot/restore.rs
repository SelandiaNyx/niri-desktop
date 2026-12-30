//! Selection, exact revalidation and per-file receipts. The state lock is
//! acquired before the destination locks in lexical order. Locks are never
//! held while a dialog is open or a validator process is running. Each
//! intermediate graph must independently pass, including the first step.

use super::{
    archive::{self, Archive, Item, Store},
    manager::{KdlBackup, KdlFileReview, KdlFileStatus, KdlRestoreReview, LIMIT, changed, invalid},
    policy,
    stage::Proposed,
};
use crate::{
    fs_safe::{
        effective_uid,
        transaction::{Directory, Lock, Snapshot},
    },
    niri::includes::Tree,
};
use niridesk_config::proof;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, ErrorKind},
    path::Path,
    time::Instant,
};

fn parent(root: &Path, path: &Path) -> io::Result<Directory> {
    let mut dir = Directory::open(root, effective_uid())?;
    for name in path.parent().ok_or_else(invalid)?.iter() {
        dir = dir.child(name, false, false)?;
    }
    Ok(dir)
}

fn version(path: &str, parent: (u64, u64), image: Option<&Snapshot>) -> String {
    proof::version(&format!("niri-recovery-v2.{parent:?}.{path}"), image)
}

pub(super) fn review(row: &KdlBackup) -> io::Result<KdlRestoreReview> {
    use KdlFileStatus::*;
    let mgr = &row.manager;
    let archive = if row.is_legacy() {
        archive::legacy_files(row)?
    } else {
        Store::open(mgr)?.exact(row)?.0
    };
    let scope = mgr.installation().ok();
    let mut reason = if row.is_legacy() {
        Legacy
    } else if scope
        .as_ref()
        .is_some_and(|(_, scope)| scope != &archive.scope)
    {
        DifferentInstallation
    } else {
        Unverified
    };
    let mut tree = None;
    if reason == Unverified
        && scope.is_some()
        && let Ok(current) = Tree::for_snapshot(&mgr.config())
        && current.verify(None).is_ok()
        && mgr.installation().ok() == scope
    {
        tree = Some(current);
        reason = Inactive;
    }
    let mut files = Vec::with_capacity(archive.files.len());
    for (relative, item) in &archive.files {
        let mut file = KdlFileReview {
            relative: relative.clone(),
            status: reason,
            diff: String::new(),
            parent: None,
        };
        let path = Path::new(relative);
        if let Some(tree) = tree.as_ref()
            && let Some(image) = tree.members().get(path)
        {
            let id = parent(tree.canonical(), path)?.identity()?;
            file.parent = Some(id);
            let before = image
                .as_ref()
                .map(|s| std::str::from_utf8(&s.data))
                .transpose()
                .map_err(|_| invalid())?;
            (file.status, file.diff) = if archive.automatic && item.installed.is_none() {
                (Unconfirmed, String::new())
            } else if before != item.text.as_deref()
                && item
                    .installed
                    .as_ref()
                    .is_some_and(|token| *token != version(relative, id, image.as_ref()))
            {
                (Superseded, String::new())
            } else {
                policy::compare(relative, before, item.text.as_deref())
            };
        }
        files.push(file);
    }
    if let Some(tree) = tree.as_ref() {
        tree.verify(None)?;
    }
    Ok(KdlRestoreReview {
        row: row.clone(),
        archive,
        files,
        tree,
    })
}

struct Step<'a> {
    name: &'a str,
    text: Option<&'a str>,
    parent: &'a Path,
    parent_id: (u64, u64),
}

impl KdlRestoreReview {
    fn steps(&self, selected: &[usize]) -> io::Result<Vec<Step<'_>>> {
        if selected.is_empty() || selected.len() > self.files.len() {
            return Err(invalid());
        }
        let mut seen = BTreeSet::new();
        let mut steps = Vec::with_capacity(selected.len());
        for &i in selected {
            let file = self.files.get(i).ok_or_else(invalid)?;
            if !file.status.selectable() || !seen.insert(i) {
                return Err(invalid());
            }
            let name = file.path();
            steps.push(Step {
                name,
                text: self
                    .archive
                    .files
                    .get(name)
                    .ok_or_else(invalid)?
                    .text
                    .as_deref(),
                parent: Path::new(name).parent().ok_or_else(invalid)?,
                parent_id: file.parent.ok_or_else(invalid)?,
            });
        }
        Ok(steps)
    }

    fn check(&self, tree: &Tree, store: &Store<'_>) -> io::Result<()> {
        let (root, scope) = self.row.manager.installation()?;
        if root != tree.canonical() || scope != self.archive.scope {
            return Err(changed());
        }
        store.reviewed(&self.row)?;
        tree.verify(None)
    }
}

pub(super) fn apply(
    plan: &KdlRestoreReview,
    selected: &[usize],
    validate: impl Fn(&Tree, &Proposed<'_>, Instant) -> io::Result<()>,
    between: impl Fn(usize) -> io::Result<()>,
) -> io::Result<KdlBackup> {
    let steps = plan.steps(selected)?;
    let mut tree = plan.tree.clone().ok_or_else(invalid)?;
    let store = Store::open(&plan.row.manager)?;
    plan.check(&tree, &store)?;
    let start = Instant::now();
    let mut proposed = Proposed::new();
    let mut parents = BTreeMap::new();
    // A display trial holds the installation lock through its final
    // compositor acknowledgement. Even a nested layout-only restore must
    // not trigger the file watcher while that trial is still in flight.
    parents.insert(
        Path::new(""),
        Directory::open(tree.canonical(), effective_uid())?,
    );
    let mut history = Archive::new(plan.archive.scope.clone(), true)?;
    for step in &steps {
        let path = Path::new(step.name);
        let folder = parent(tree.canonical(), path)?;
        if folder.identity()? != step.parent_id {
            return Err(changed());
        }
        parents.entry(step.parent).or_insert(folder);
        let old = tree.members().get(path).ok_or_else(invalid)?;
        let text = old
            .as_ref()
            .map(|v| String::from_utf8(v.data.clone()))
            .transpose()
            .map_err(|_| invalid())?;
        history.files.insert(
            step.name.to_owned(),
            Item {
                text,
                installed: None,
            },
        );
        proposed.insert(path, step.text);
        validate(&tree, &proposed, start)?;
    }
    let history_lock = store.dir.lock()?;
    let locks = parents
        .iter()
        .map(|(name, dir)| Ok((*name, dir.lock()?)))
        .collect::<io::Result<BTreeMap<_, _>>>()?;
    between(0)?;
    plan.check(&tree, &store)?;
    let mut proof = store.write(&history_lock, &history, None, || plan.check(&tree, &store))?;
    let mut session = Session {
        plan,
        store: &store,
        history_lock: &history_lock,
        history: &mut history,
        proof: &mut proof,
    };
    // Once this durable pending record exists never silently retry, even
    // if a later readback fails. Each verified prefix has its own exact undo.
    let mut publish = || {
        for (index, step) in steps.iter().enumerate() {
            if index > 0 {
                between(index)?;
            }
            let lock = locks.get(step.parent).ok_or_else(invalid)?;
            session.install(step, lock, &mut tree)?;
        }
        session.history.pending = false;
        session.save(&tree)?;
        store.row(session.history, session.proof)
    };
    publish().map_err(|_| io::Error::from(ErrorKind::Interrupted))
}

struct Session<'a> {
    plan: &'a KdlRestoreReview,
    store: &'a Store<'a>,
    history_lock: &'a Lock<'a>,
    history: &'a mut Archive,
    proof: &'a mut Snapshot,
}

impl Session<'_> {
    fn save(&mut self, tree: &Tree) -> io::Result<()> {
        *self.proof =
            self.store
                .write(self.history_lock, self.history, Some(self.proof), || {
                    self.plan.check(tree, self.store)
                })?;
        Ok(())
    }

    fn install(&mut self, step: &Step<'_>, lock: &Lock<'_>, tree: &mut Tree) -> io::Result<()> {
        let path = Path::new(step.name);
        let name = path.file_name().ok_or_else(invalid)?;
        self.plan.check(tree, self.store)?;
        if parent(tree.canonical(), path)?.identity()? != step.parent_id {
            return Err(changed());
        }
        let old = tree.members().get(path).ok_or_else(invalid)?.as_ref();
        let mode = old.map_or(0o600, |v| v.stamp.mode);
        let desired = step.text.map(|s| (s.as_bytes(), mode));
        let installed = lock.replace(name, LIMIT, old, desired, |actual| {
            // Record only an observed install. A crash before this point
            // leaves a local preimage for inspection, never an undo grant.
            let next = tree.snapshot_installed(path, actual)?;
            let item = self.history.files.get_mut(step.name).ok_or_else(invalid)?;
            item.installed = Some(version(step.name, step.parent_id, actual));
            self.save(&next)
        })?;
        *tree = tree.snapshot_installed(path, installed.as_ref())?;
        self.plan.check(tree, self.store)
    }
}
