//! On-demand review and one-step undo through the existing static config
//! transaction. Source paths never cross Polkit. A package manager may
//! change or remove the candidate during authorization, so submit only the
//! exact reviewed bytes and leave both the old and new candidates alone.

use std::io::ErrorKind;
use std::path::Path;
use std::sync::Arc;

use niridesk_config::SystemTarget;

use crate::system_ops::{
    ConfigDocument, ConfigFilesManager, SystemOpsError, generate_unified_diff,
};

use super::{ETC_ROOT_PATH, PacFileEntry, PacFileKind, pair::Pair};

/// Stable, content-free outcomes. Never turn a failed read, dismissal or
/// uncertain post-write status into "identical", "saved" or a retry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PacReviewError {
    Unavailable,
    UnsupportedText,
    ProtectedContent,
    Changed,
    CompareOnly,
    Cancelled,
    HelperMissing,
    Rejected,
    Unconfirmed,
}

impl From<SystemOpsError> for PacReviewError {
    fn from(error: SystemOpsError) -> Self {
        use SystemOpsError as E;
        match error {
            E::PermissionDenied(s) if s == "config-authorization-cancelled" => Self::Cancelled,
            E::PermissionDenied(s) if s == "config-helper-unavailable" => Self::HelperMissing,
            E::PermissionDenied(_) | E::Validation(_) => Self::Rejected,
            E::Io(e) if matches!(e.kind(), ErrorKind::AlreadyExists | ErrorKind::WouldBlock) => {
                Self::Changed
            }
            _ => Self::Unconfirmed,
        }
    }
}

/// Only a review assembled from this process's pinned /etc can carry a
/// proposal. No Debug/serde, external setters, path-based writes or deletes.
#[derive(Clone)]
pub struct PacFileReview(Arc<Review>);
struct Review {
    entry: PacFileEntry,
    pair: Pair,
    diff: String,
    approved: Option<Approved>,
}

struct Approved {
    manager: ConfigFilesManager,
    document: ConfigDocument,
}

/// Returned only after a successful write, readback and exact inverse check.
/// Other edits, even byte-identical external replacements, invalidate it.
#[derive(Clone)]
pub struct PacUndo {
    manager: ConfigFilesManager,
    original: ConfigDocument,
    document: ConfigDocument,
}

impl PacUndo {
    pub fn original(&self) -> &str {
        self.original.text()
    }

    pub async fn undo(&self) -> Result<(), PacReviewError> {
        let after = self.manager.undo_document(&self.document).await?;
        if !after.exists() || after.text() != self.original() {
            return Err(PacReviewError::Unconfirmed);
        }
        Ok(())
    }
}

impl PacFileReview {
    /// Call on a worker only after an explicit request. Metadata hints from
    /// the scan are checked, never trusted for opening files.
    pub fn open(entry: &PacFileEntry) -> Result<Self, PacReviewError> {
        let pair = Pair::read(Path::new(ETC_ROOT_PATH), entry)?;
        let approved = eligible_target(entry, &pair).and_then(|target| {
            let manager = ConfigFilesManager::from_default_paths();
            let document = manager.open_document(target.id()).ok()?;
            let item = document.entry();
            if !item.requires_polkit
                || item.read_only
                || item.id != target.id()
                || item.path.as_os_str() != entry.live_path.as_os_str()
                || !document.exists()
                || pair.live() != Some(document.text())
            {
                return None;
            }
            Some(Approved { manager, document })
        });
        Ok(Self::assemble(entry, pair, approved))
    }

    fn assemble(entry: &PacFileEntry, pair: Pair, approved: Option<Approved>) -> Self {
        let diff = generate_unified_diff(
            pair.live().unwrap_or_default(),
            pair.candidate(),
            &entry.relative_live_path,
        );
        Self(Arc::new(Review {
            entry: entry.clone(),
            pair,
            diff,
            approved,
        }))
    }

    pub fn live(&self) -> Option<&str> {
        self.0.pair.live()
    }
    pub fn candidate(&self) -> &str {
        self.0.pair.candidate()
    }
    pub fn diff(&self) -> &str {
        &self.0.diff
    }
    pub fn can_apply(&self) -> bool {
        self.0.approved.is_some()
    }

    pub async fn apply(&self) -> Result<PacUndo, PacReviewError> {
        self.apply_in(Path::new(ETC_ROOT_PATH)).await
    }

    async fn apply_in(&self, root: &Path) -> Result<PacUndo, PacReviewError> {
        let approved = self
            .0
            .approved
            .as_ref()
            .ok_or(PacReviewError::CompareOnly)?;
        self.recheck(root)?;
        // ConfigDocument binds the live version, exact parent and backup
        // scope. The root helper checks its own copy before atomic commit.
        let after = approved
            .manager
            .save_document(&approved.document, self.candidate())
            .await?;
        if !after.exists()
            || after.text() != self.candidate()
            || after.undo_text() != Some(self.live())
            || self.live().is_none()
        {
            return Err(PacReviewError::Unconfirmed);
        }
        Ok(PacUndo {
            manager: approved.manager.clone(),
            original: approved.document.clone(),
            document: after,
        })
    }

    fn recheck(&self, root: &Path) -> Result<(), PacReviewError> {
        let current = Pair::read(root, &self.0.entry).map_err(|_| PacReviewError::Changed)?;
        if current != self.0.pair {
            return Err(PacReviewError::Changed);
        }
        Ok(())
    }
}

fn eligible_target(entry: &PacFileEntry, pair: &Pair) -> Option<SystemTarget> {
    // An editor policy does not imply permission to import package output.
    // In particular, targets with external includes or signatures require
    // their own preview of all dependent files.
    let target = [
        SystemTarget::Hosts,
        SystemTarget::ZramDropin,
        SystemTarget::ModulesLoad,
        SystemTarget::Blacklist,
        SystemTarget::VirtualMemory,
        SystemTarget::HugePages,
    ]
    .into_iter()
    .find(|t| entry.live_path.as_os_str() == Path::new(t.path()).as_os_str())?;
    if entry.kind != PacFileKind::Pacnew
        || entry.pac_path.as_os_str() != Path::new(&format!("{}.pacnew", target.path())).as_os_str()
    {
        return None;
    }
    let old = pair.live()?;
    let proposed = pair.candidate();
    if old == proposed || !retains_original(old, proposed) {
        return None;
    }
    target.validate(Some(old), Some(proposed)).ok()?;
    target.validate(Some(proposed), Some(old)).ok()?;
    Some(target)
}

/// A valid replacement can still silently discard local comments,
/// duplicate lines or custom rules. Only intact, ordered additions qualify.
/// Larger changes remain available for comparison, never an implicit merge.
fn retains_original(old: &str, proposed: &str) -> bool {
    let mut lines = proposed.split_inclusive('\n');
    old.split_inclusive('\n')
        .all(|original| lines.any(|line| line == original))
}

#[cfg(test)]
mod tests;
