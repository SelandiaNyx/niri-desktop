//! Review and persist the dedicated ZRAM swap fragment through ConfigFilesManager.
//!
//! No shell, generator execution, daemon reload, swapoff, or unit restart.
//! This file describes the next boot. An already active swap device stays
//! untouched. A review binds a proposal to the exact document it was made
//! from. The manager owns snapshot identity checks, Polkit, backups and undo.

use niridesk_config::zram::{self, DROPIN_PATH};

use crate::system_ops::{
    ConfigDocument, ConfigFilesManager, SystemOpsError, generate_unified_diff,
};

const SPEC: &str = "etc.zram_niridesk";

/// Operation categories for localized UI. Never display raw privileged
/// diagnostics or unknown lines from another administrator's configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZramError {
    Unreadable,
    Unsupported,
    InvalidSize,
    InvalidAlgorithm,
    NoChange,
    NoUndo,
    ReadOnly,
}

/// One verified drop-in, independent of live sysfs and other fragments.
#[derive(Clone)]
pub struct ZramConfig {
    document: ConfigDocument,
    size: Option<String>,
    algorithm: Option<String>,
}

/// Immutable, single-use confirmation. The same bytes shown in the diff
/// are sent to the manager, and the resulting document must match exactly.
pub struct ZramReview {
    original: ConfigDocument,
    undo: bool,
    target: Option<String>,
    diff: String,
}

impl ZramConfig {
    /// Synchronous manager discovery and file read. Call from a worker.
    pub fn open() -> Result<Self, ZramError> {
        let document = ConfigFilesManager::from_default_paths()
            .open_document(SPEC)
            .map_err(|_| ZramError::Unreadable)?;
        Self::from_document(document)
    }

    fn from_document(document: ConfigDocument) -> Result<Self, ZramError> {
        let fields = zram::read_dropin(document.text()).map_err(|_| ZramError::Unsupported)?;
        Ok(Self {
            size: fields.size.map(str::to_owned),
            algorithm: fields.algorithm.map(str::to_owned),
            document,
        })
    }

    /// Lightweight validation for the optional custom entry, without any I/O.
    pub fn valid_size(size: &str) -> bool {
        zram::validate_size(size).is_ok()
    }

    pub fn size(&self) -> Option<&str> {
        self.size.as_deref()
    }
    pub fn algorithm(&self) -> Option<&str> {
        self.algorithm.as_deref()
    }
    pub fn exists(&self) -> bool {
        self.document.exists()
    }

    /// A readable snapshot with unusual ownership or mode is inspection-only.
    pub fn read_only(&self) -> bool {
        self.document.entry().read_only
    }

    pub fn can_undo(&self) -> bool {
        self.document.can_undo() && undo_target(self.document.undo_text()).is_ok()
    }

    /// A None selection means preserve spelling or inheritance. No default
    /// algorithm, capacity or legacy-file value is substituted as a side effect.
    pub fn review(
        &self,
        size: Option<&str>,
        algorithm: Option<&str>,
    ) -> Result<ZramReview, ZramError> {
        if self.read_only() {
            return Err(ZramError::ReadOnly);
        }
        let next = propose(self.document.text(), size, algorithm)?;
        Ok(self.make_review(false, Some(next)))
    }

    pub fn review_undo(&self) -> Result<ZramReview, ZramError> {
        if !self.document.can_undo() {
            return Err(ZramError::NoUndo);
        }
        let previous = undo_target(self.document.undo_text())?;
        Ok(self.make_review(true, previous.map(str::to_owned)))
    }

    fn make_review(&self, undo: bool, target: Option<String>) -> ZramReview {
        let diff = generate_unified_diff(
            self.document.text(),
            target.as_deref().unwrap_or_default(),
            DROPIN_PATH.trim_start_matches('/'),
        );
        ZramReview {
            original: self.document.clone(),
            undo,
            target,
            diff,
        }
    }
}

impl ZramReview {
    pub fn diff(&self) -> &str {
        &self.diff
    }
    pub fn is_undo(&self) -> bool {
        self.undo
    }
    pub fn removes_file(&self) -> bool {
        self.target.is_none()
    }

    /// Run after explicit confirmation on the async runtime. The manager
    /// returns its post-operation readback, not our in-memory proposal.
    pub async fn apply(self) -> Result<ZramConfig, SystemOpsError> {
        let manager = ConfigFilesManager::from_default_paths();
        let document = if self.undo {
            manager.undo_document(&self.original).await
        } else if let Some(proposed) = self.target.as_deref() {
            manager.save_document(&self.original, proposed).await
        } else {
            return Err(SystemOpsError::Validation("missing ZRAM review".into()));
        }?;
        verify(self.target.as_deref(), document.exists(), document.text())?;
        ZramConfig::from_document(document)
            .map_err(|_| SystemOpsError::CommandFailed("config-readback-failed".into()))
    }
}

fn propose(
    current: &str,
    size: Option<&str>,
    algorithm: Option<&str>,
) -> Result<String, ZramError> {
    if let Some(size) = size {
        zram::validate_size(size).map_err(|_| ZramError::InvalidSize)?;
    }
    if let Some(algorithm) = algorithm {
        zram::validate_algorithm(algorithm).map_err(|_| ZramError::InvalidAlgorithm)?;
    }
    let next = zram::patch_fields(current, size, algorithm).map_err(|_| ZramError::Unsupported)?;
    if next == current {
        return Err(ZramError::NoChange);
    }
    Ok(next)
}

fn undo_target(snapshot: Option<Option<&str>>) -> Result<Option<&str>, ZramError> {
    let target = snapshot.ok_or(ZramError::NoUndo)?;
    if let Some(text) = target {
        zram::validate_dropin(text).map_err(|_| ZramError::Unsupported)?;
    }
    Ok(target)
}

fn verify(expected: Option<&str>, exists: bool, text: &str) -> Result<(), SystemOpsError> {
    if expected.is_some() != exists || expected.unwrap_or_default() != text {
        Err(SystemOpsError::CommandFailed(
            "config-readback-failed".into(),
        ))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_retains_an_unselected_rule_and_never_edits_another_section() {
        let old = "# own\n[zram0]\nzram-size=min(ram/2,16384)\ncompression-algorithm=zstd\n";
        let new = propose(old, None, Some("lz4")).unwrap();
        assert_eq!(new, old.replace("zstd", "lz4"));
        assert_eq!(propose(old, None, Some("zstd")), Err(ZramError::NoChange));
        assert_eq!(
            propose(old, Some("ram/0"), None),
            Err(ZramError::InvalidSize)
        );
        assert_eq!(
            propose(old, None, Some("gzip")),
            Err(ZramError::InvalidAlgorithm)
        );
        assert_eq!(
            propose("[zram1]", Some("ram"), None),
            Err(ZramError::Unsupported)
        );
    }

    #[test]
    fn deletion_and_an_empty_file_are_distinct_and_undo_cannot_restore_commands() {
        assert_eq!(undo_target(None), Err(ZramError::NoUndo));
        assert_eq!(undo_target(Some(None)), Ok(None));
        assert_eq!(undo_target(Some(Some(""))), Ok(Some("")));
        assert_eq!(
            undo_target(Some(Some("set! x=foo"))),
            Err(ZramError::Unsupported)
        );
        assert!(verify(None, false, "").is_ok());
        for failure in [
            verify(None, true, ""),
            verify(Some(""), false, ""),
            verify(Some("same"), true, "different"),
        ] {
            assert!(
                matches!(failure,Err(SystemOpsError::CommandFailed(code)) if code=="config-readback-failed")
            );
        }
    }
}
