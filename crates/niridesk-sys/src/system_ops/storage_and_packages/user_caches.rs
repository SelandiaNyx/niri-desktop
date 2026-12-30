//! Review a single XDG home cache on demand, then consume the private review
//! once. No arbitrary-path deletion API, elevated access or external trash.
//! Only escaped base names are displayed. Missing roots stay absent.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

use crate::fs_safe;

mod description;
mod erase;
mod inventory;
mod scope;
mod selection;
pub use selection::TrashCandidate;
#[cfg(test)]
mod tests;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SafeCacheTarget {
    Thumbnails,
    Trash,
}

/// An item is one thumbnail or one matched trash entry (including descendants).
/// Logical file lengths are not a measurement of available space on the volume.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CleanupSummary {
    pub items: usize,
    pub files: usize,
    pub bytes: u64,
    pub skipped: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CleanupResult {
    pub removed: CleanupSummary,
    /// A change or I/O error interrupted the operation. A trash directory may
    /// have been only partly processed. Do not auto-retry with a new review.
    pub interrupted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CleanupIssue {
    Unavailable,
    Changed,
    Busy,
    Limit,
}

// A child forked on another thread can keep a duplicate open until exec.
// Dropping only our descriptor may then leave another Studio request seeing
// Busy even after apply() has returned. Unlock on every exit, including
// failed revalidation, while we still hold the original directory.
struct CleanupLock<'a>(&'a File);

impl Drop for CleanupLock<'_> {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

impl From<io::Error> for CleanupIssue {
    fn from(_: io::Error) -> Self {
        Self::Unavailable
    }
}

/// The held directory descriptor prevents root inode reuse while the dialog
/// is open. This capability cannot be constructed from a path or serialized.
pub struct CleanupReview {
    target: SafeCacheTarget,
    base: PathBuf,
    held: Option<(File, inventory::Inventory)>,
    selection: Vec<bool>,
    selected: usize,
}

impl SafeCacheTarget {
    pub fn review(self) -> Result<CleanupReview, CleanupIssue> {
        let uid = fs_safe::effective_uid();
        if uid == 0 || uid != fs_safe::real_uid() {
            return Err(CleanupIssue::Unavailable);
        }
        let (key, fallback) = match self {
            Self::Thumbnails => ("XDG_CACHE_HOME", ".cache"),
            Self::Trash => ("XDG_DATA_HOME", ".local/share"),
        };
        // Never silently redirect an explicit malformed base to another cache.
        if std::env::var_os(key).is_some_and(|v| !v.is_empty() && !Path::new(&v).is_absolute()) {
            return Err(CleanupIssue::Unavailable);
        }
        self.review_in(fs_safe::resolve_xdg_dir_strict(key, fallback)?)
    }

    fn review_in(self, base: PathBuf) -> Result<CleanupReview, CleanupIssue> {
        let held = match scope::root(&base, self) {
            Ok(root) => {
                let inventory = inventory::inspect(&root, self)?;
                Some((root, inventory))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        let items = if self == Self::Trash {
            held.as_ref().map_or(0, |(_, p)| p.summary.items)
        } else {
            0
        };
        Ok(CleanupReview {
            selection: vec![false; items],
            selected: 0,
            target: self,
            base,
            held,
        })
    }
}

impl CleanupReview {
    pub fn summary(&self) -> CleanupSummary {
        self.held
            .as_ref()
            .map_or_else(CleanupSummary::default, |(_, plan)| plan.summary)
    }

    /// Must run off the GTK thread. All preflight errors occur before the
    /// first mutation. Later failures return exact confirmed progress.
    pub fn apply(self) -> Result<CleanupResult, CleanupIssue> {
        let summary = self.summary();
        if self.selected_items() == 0 {
            return Ok(CleanupResult {
                removed: CleanupSummary {
                    skipped: summary.items + summary.skipped,
                    ..Default::default()
                },
                interrupted: false,
            });
        }
        let (root, mut plan) = self.held.ok_or(CleanupIssue::Unavailable)?;
        // Serialize Studio operations, then re-open the path and review again.
        // File managers do not take this advisory lock. The erase step also
        // compares each individual object, including changes after preflight.
        root.try_lock().map_err(|e| match e {
            std::fs::TryLockError::WouldBlock => CleanupIssue::Busy,
            std::fs::TryLockError::Error(_) => CleanupIssue::Unavailable,
        })?;
        let _lock = CleanupLock(&root);
        let verify = || {
            let fresh = scope::root(&self.base, self.target).map_err(|_| CleanupIssue::Changed)?;
            if scope::Stamp::read(&fresh)? != plan.root {
                return Err(CleanupIssue::Changed);
            }
            Ok(fresh)
        };
        if inventory::inspect(&verify()?, self.target)? != plan {
            return Err(CleanupIssue::Changed);
        }
        let fresh = verify()?;
        if self.target == SafeCacheTarget::Trash {
            // Filter only after complete revalidation. A changed sort order
            // must never redirect a checkbox to a different item.
            let [group] = plan.groups.as_mut_slice() else {
                return Err(CleanupIssue::Changed);
            };
            if group.items.len() != self.selection.len() {
                return Err(CleanupIssue::Changed);
            }
            let mut bits = self.selection.into_iter();
            group.items.retain(|_| bits.next() == Some(true));
            if group.items.len() != self.selected {
                return Err(CleanupIssue::Changed);
            }
        }
        Ok(erase::apply(&fresh, &plan, || verify().is_ok()))
    }
}
