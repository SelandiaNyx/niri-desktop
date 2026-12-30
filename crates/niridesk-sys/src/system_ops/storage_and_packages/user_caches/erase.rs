//! Delete only reviewed names. A fresh, same-directory, no-replace claim
//! separates the inspected inode from writers reusing its public name. Never
//! discover more candidates while deleting. A partial run stops at first error.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;

use ring::rand::{SecureRandom, SystemRandom};
use rustix::fs::{AtFlags, RenameFlags, renameat_with, unlinkat};

use super::inventory::{Entry, Group, Inventory, Node};
use super::scope::{self, Stamp};
use super::{CleanupIssue as Issue, CleanupResult, CleanupSummary};

fn checked(parent: &File, entry: &Entry) -> Result<File, Issue> {
    let (pin, current) = scope::pin(parent, &entry.name)?;
    if current != entry.stamp {
        return Err(Issue::Changed);
    }
    Ok(pin)
}

struct Claim<'a> {
    parent: &'a File,
    original: &'a OsStr,
    private: OsString,
    pinned: File,
    moved: Stamp,
    active: bool,
}

impl<'a> Claim<'a> {
    fn take(parent: &'a File, entry: &'a Entry) -> Result<Self, Issue> {
        let mut bytes = [0u8; 16];
        SystemRandom::new()
            .fill(&mut bytes)
            .map_err(|_| Issue::Unavailable)?;
        let private = OsString::from(format!(
            ".niridesk-clean-{:032x}",
            u128::from_ne_bytes(bytes)
        ));
        let pinned = checked(parent, entry)?;
        renameat_with(
            parent,
            &entry.name,
            parent,
            &private,
            RenameFlags::NOREPLACE,
        )
        .map_err(|_| Issue::Changed)?;
        let mut claim = Self {
            parent,
            original: &entry.name,
            private,
            pinned,
            active: true,
            moved: entry.stamp,
        };
        // A rename has no "only if this inode" condition on Linux. Validate
        // the moved name AND the still-open inode. Never unlink a raced-in
        // replacement, even if it looked like an eligible thumbnail too.
        let (_, moved) = scope::pin(parent, &claim.private)?;
        if !moved.after_move(&entry.stamp) || moved != Stamp::read(&claim.pinned)? {
            return Err(Issue::Changed);
        }
        claim.moved = moved;
        Ok(claim)
    }

    fn finish(mut self, entry: &Entry, stats: &mut CleanupSummary) -> Result<(), Issue> {
        let expected = &entry.stamp;
        let (_, current) = scope::pin(self.parent, &self.private)?;
        let ok = if expected.directory {
            current.same_dir(expected)
        } else {
            current == self.moved
        };
        if !ok || current != Stamp::read(&self.pinned)? {
            return Err(Issue::Changed);
        }
        // rmdir is itself the final emptiness check. A newly created child
        // keeps the directory alive. Never recurse over a second listing.
        let flags = if current.directory {
            AtFlags::REMOVEDIR
        } else {
            AtFlags::empty()
        };
        unlinkat(self.parent, &self.private, flags).map_err(|_| Issue::Changed)?;
        self.active = false;
        if !current.directory {
            stats.files += 1;
            stats.bytes = stats.bytes.saturating_add(current.length);
        }
        Ok(())
    }
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        if self.active {
            // Best effort on interruption. A concurrent writer may have
            // reclaimed the original name. Leave the claim in that case.
            let _ = renameat_with(
                self.parent,
                &self.private,
                self.parent,
                self.original,
                RenameFlags::NOREPLACE,
            );
        }
    }
}

fn erase_children(
    claim: &Claim<'_>,
    node: &Node,
    progress: &mut CleanupSummary,
) -> Result<(), Issue> {
    if node.entry.stamp.directory {
        let folder = scope::folder(claim.parent, &claim.private)?;
        let stamp = Stamp::read(&folder)?;
        if !stamp.after_move(&node.entry.stamp) || stamp != Stamp::read(&claim.pinned)? {
            return Err(Issue::Changed);
        }
        for child in &node.children {
            let sub = Claim::take(&folder, &child.entry)?;
            erase_children(&sub, child, progress)?;
            sub.finish(&child.entry, progress)?;
        }
    }
    Ok(())
}

fn directory(parent: &File, entry: &Entry) -> Result<File, Issue> {
    let dir = scope::folder(parent, &entry.name)?;
    if !Stamp::read(&dir)?.same_dir(&entry.stamp) {
        return Err(Issue::Changed);
    }
    Ok(dir)
}

fn process_group(
    root: &File,
    group: &Group,
    stats: &mut CleanupSummary,
    live: &impl Fn() -> bool,
) -> Result<(), Issue> {
    for item in &group.items {
        if !live() {
            return Err(Issue::Changed);
        }
        let mut parent = root.try_clone()?;
        for anchor in &group.parents {
            parent = directory(&parent, anchor)?;
        }
        // Validate the restore record before touching the payload. Keep the
        // record under its public name until payload deletion has succeeded.
        let info = match (&group.info_dir, &item.info) {
            (Some(dir), Some(info)) => {
                let dir = directory(root, dir)?;
                let pin = checked(&dir, info)?;
                Some((dir, info, pin))
            }
            (None, None) => None,
            _ => return Err(Issue::Changed),
        };
        let claim = Claim::take(&parent, &item.data.entry)?;
        if let Some((dir, entry, _)) = &info {
            let _pin = checked(dir, entry)?;
        }
        erase_children(&claim, &item.data, stats)?;
        claim.finish(&item.data.entry, stats)?;
        if let Some((dir, entry, _pin)) = &info {
            if !matches!(scope::pin(&parent,&item.data.entry.name), Err(e) if e.kind()==io::ErrorKind::NotFound)
            {
                return Err(Issue::Changed);
            }
            let record = Claim::take(dir, entry)?;
            record.finish(entry, stats)?;
        }
        stats.items += 1;
    }
    Ok(())
}

pub(super) fn apply(root: &File, plan: &Inventory, live: impl Fn() -> bool) -> CleanupResult {
    let mut removed = CleanupSummary {
        skipped: plan.summary.skipped,
        ..Default::default()
    };
    let interrupted = plan
        .groups
        .iter()
        .try_for_each(|group| process_group(root, group, &mut removed, &live))
        .is_err();
    removed.skipped += plan.summary.items.saturating_sub(removed.items);
    CleanupResult {
        removed,
        interrupted,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system_ops::create_unique_stage_dir;
    use std::fs;

    #[test]
    fn canceled_claim_restores_without_overwriting_a_concurrent_replacement() {
        let stage = create_unique_stage_dir("cache-claim").unwrap();
        let dir = File::open(&stage.0).unwrap();
        let original = stage.0.join("source");
        fs::write(&original, "first").unwrap();
        let entry = || Entry {
            name: "source".into(),
            stamp: scope::pin(&dir, OsStr::new("source")).unwrap().1,
        };
        drop(Claim::take(&dir, &entry()).unwrap());
        assert_eq!(fs::read(&original).unwrap(), b"first");
        let recorded = entry();
        let claim = Claim::take(&dir, &recorded).unwrap();
        let temporary = stage.0.join(&claim.private);
        fs::write(&original, "new").unwrap();
        drop(claim);
        assert_eq!(fs::read(&original).unwrap(), b"new");
        assert_eq!(fs::read(temporary).unwrap(), b"first");
    }

    #[test]
    fn new_child_of_moved_directory_is_never_recursively_removed() {
        let stage = create_unique_stage_dir("cache-child").unwrap();
        let dir = File::open(&stage.0).unwrap();
        let original = stage.0.join("folder");
        fs::create_dir(&original).unwrap();
        let entry = Entry {
            name: "folder".into(),
            stamp: scope::pin(&dir, OsStr::new("folder")).unwrap().1,
        };
        let claim = Claim::take(&dir, &entry).unwrap();
        fs::write(stage.0.join(&claim.private).join("new"), "keep").unwrap();
        let mut stats = CleanupSummary::default();
        assert!(claim.finish(&entry, &mut stats).is_err());
        assert_eq!(stats, CleanupSummary::default());
        assert_eq!(fs::read(original.join("new")).unwrap(), b"keep");
    }
}
