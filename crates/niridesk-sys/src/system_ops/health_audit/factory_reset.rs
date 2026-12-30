//! Scope-by-scope factory reset and exact undo. No automatic writes, file
//! creation at a managed target, active session commands or user-defined
//! filenames. A caller reviews one immutable set, then explicitly submits it.
//! Both operations are worker-only and share the ordinary preference locks.

mod journal;
mod layout;
mod prepare;
#[cfg(test)]
mod tests;
mod transaction;

use crate::{fs_safe::transaction::Snapshot, niri::includes::Tree, preference_document::File};
use niridesk_config::proof;
use serde::{Deserialize, Serialize};
use std::{
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const LIMIT: usize = 256 * 1024;
const DESKTOP: &str = "conf/desktop-settings.kdl";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FactoryAction {
    Reset,
    Undo,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FactoryScope {
    Appearance,
    Performance,
    NightLight,
    Power,
    Layout,
}

impl FactoryScope {
    // Install KDL last. A failed preference write must never touch a compositor
    // configuration, including via the automatic file watcher.
    pub const ALL: [Self; 5] = [
        Self::Appearance,
        Self::Performance,
        Self::NightLight,
        Self::Power,
        Self::Layout,
    ];

    fn preference(self) -> Option<File> {
        match self {
            Self::Appearance => Some(File::Appearance),
            Self::Performance => Some(File::Performance),
            Self::NightLight => Some(File::NightLight),
            Self::Power => Some(File::Power),
            Self::Layout => None,
        }
    }

    pub fn file(self) -> &'static str {
        self.preference().map_or(DESKTOP, File::name)
    }

    fn leaf(self) -> &'static std::ffi::OsStr {
        std::ffi::OsStr::new(if self == Self::Layout {
            "desktop-settings.kdl"
        } else {
            self.file()
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FactoryStatus {
    Change,
    Missing,
    Current,
    NoUndo,
    Superseded,
    Protected,
    Unverified,
}

pub struct FactoryItem {
    pub scope: FactoryScope,
    pub status: FactoryStatus,
    /// Only affected keys, never arbitrary extra records, paths or commands.
    pub diff: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FactoryIssue {
    NoChanges,
    Changed,
    Storage,
    Validation,
    Cancelled,
    Reverted,
    Incomplete,
}

impl From<io::Error> for FactoryIssue {
    fn from(err: io::Error) -> Self {
        match err.kind() {
            ErrorKind::AlreadyExists | ErrorKind::WouldBlock => Self::Changed,
            _ => Self::Storage,
        }
    }
}

struct Change {
    scope: FactoryScope,
    parent: (u64, u64),
    key: String,
    before: Snapshot,
    next: String,
    tree: Option<Tree>,
    // Layout originals are available in memory for exact compensation.
    // Only reviewed, command-free inverses may cross the journal boundary.
    layout_backup: Option<String>,
}

impl Change {
    fn version(&self, snapshot: &Snapshot) -> String {
        proof::version(&self.key, Some(snapshot))
    }

    fn backup(&self) -> io::Result<&str> {
        if self.scope == FactoryScope::Layout {
            return self.layout_backup.as_deref().ok_or_else(invalid);
        }
        std::str::from_utf8(&self.before.data).map_err(|_| ErrorKind::InvalidData.into())
    }
}

/// Raw snapshots and journal contents stay private. A caller can neither
/// replace a proposal nor supply different roots at the time of execution.
pub struct FactoryReview {
    state: PathBuf,
    state_id: Option<(u64, u64)>,
    journal: journal::Image,
    action: FactoryAction,
    changes: Vec<Change>,
    items: Vec<FactoryItem>,
}

impl FactoryReview {
    pub async fn inspect(
        config: PathBuf,
        action: FactoryAction,
        selection: Vec<FactoryScope>,
    ) -> Result<Self, FactoryIssue> {
        let state = tokio::task::spawn_blocking(crate::state_root_dir)
            .await
            .map_err(|_| FactoryIssue::Storage)?;
        Self::inspect_in(config, state, action, selection).await
    }

    pub fn items(&self) -> &[FactoryItem] {
        &self.items
    }
    pub fn count(&self) -> usize {
        self.changes.len()
    }
    pub fn action(&self) -> FactoryAction {
        self.action
    }
    pub fn interrupted(&self) -> bool {
        !self.journal.value.pending.is_empty()
    }

    /// Stop before the first write when the requesting view goes away.
    /// Once started, finish verification or exact compensation independently
    /// of the GTK task lifetime. Never await inside a multi-file commit.
    pub async fn apply(
        self,
        cancelled: Arc<AtomicBool>,
    ) -> Result<Vec<FactoryScope>, FactoryIssue> {
        if self.changes.is_empty() {
            return Err(FactoryIssue::NoChanges);
        }
        if cancelled.load(Ordering::Acquire) {
            return Err(FactoryIssue::Cancelled);
        }
        for change in &self.changes {
            if let Some(tree) = &change.tree {
                tree.validate(DESKTOP, change.next.clone())
                    .await
                    .map_err(|_| FactoryIssue::Validation)?;
            }
        }
        tokio::task::spawn_blocking(move || transaction::commit(self, &cancelled, |_| Ok(())))
            .await
            .map_err(|_| FactoryIssue::Incomplete)?
    }
}

fn changed() -> io::Error {
    ErrorKind::AlreadyExists.into()
}
fn invalid() -> io::Error {
    ErrorKind::InvalidData.into()
}

fn path_key(root: &Path, scope: FactoryScope) -> String {
    proof::scope_key("factory-v1", &root.join(scope.file()))
}
