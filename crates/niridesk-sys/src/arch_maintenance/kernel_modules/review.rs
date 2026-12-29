//! Prepare the precise module-policy diff shown in Studio and commit the
//! same document through ConfigFilesManager. Saves and reversals share
//! syntax, conflict and runtime guards. No executable fallback, separate
//! archive path or immediate kernel state changes are supported.

use super::{
    ConfigDocument, ConfigFilesManager, KernelModulesSnapshot, ModuleError, ModulePolicy,
    SystemOpsError,
};
use crate::system_ops::generate_unified_diff;

pub struct ModuleReview {
    policy: ModulePolicy,
    original: ConfigDocument,
    target: Option<String>,
    undo: bool,
    diff: String,
}

impl KernelModulesSnapshot {
    pub fn review(
        &self,
        policy: ModulePolicy,
        name: &str,
        add: bool,
    ) -> Result<ModuleReview, ModuleError> {
        self.check_edit(policy, name, add)?;
        let current = self.rules(policy)?.document.text();
        let target = policy
            .patch(current, name, add)
            .map_err(|_| ModuleError::Limit)?;
        self.make_review(policy, Some(target), false)
    }

    pub fn review_undo(&self, policy: ModulePolicy) -> Result<ModuleReview, ModuleError> {
        let original = &self.rules(policy)?.document;
        if !original.can_undo() {
            return Err(ModuleError::NoUndo);
        }
        let target = original.undo_text().ok_or(ModuleError::NoUndo)?;
        self.make_review(policy, target.map(str::to_owned), true)
    }

    fn make_review(
        &self,
        policy: ModulePolicy,
        target: Option<String>,
        undo: bool,
    ) -> Result<ModuleReview, ModuleError> {
        let original = &self.rules(policy)?.document;
        let current = original.exists().then(|| original.text());
        let proposed = target.as_deref();
        if current == proposed {
            return Err(ModuleError::NoChange);
        }
        let newly_added = policy
            .additions(current, proposed)
            .map_err(|_| ModuleError::Unsupported)?;
        for name in newly_added {
            self.check_edit(policy, &name, true)?;
        }
        let diff = generate_unified_diff(
            original.text(),
            proposed.unwrap_or_default(),
            policy.path().trim_start_matches('/'),
        );
        Ok(ModuleReview {
            policy,
            original: original.clone(),
            target,
            undo,
            diff,
        })
    }
}

impl ModuleReview {
    pub fn policy(&self) -> ModulePolicy {
        self.policy
    }

    pub fn diff(&self) -> &str {
        &self.diff
    }

    pub fn removes_file(&self) -> bool {
        self.target.is_none()
    }

    pub fn is_undo(&self) -> bool {
        self.undo
    }

    /// Must be dispatched to a worker after confirmation. The privileged
    /// manager verifies the starting snapshot and repeats the live and
    /// peer-file checks using its own authoritative data.
    pub async fn apply(self) -> Result<(), SystemOpsError> {
        let manager = ConfigFilesManager::from_default_paths();
        let actual = if self.undo {
            manager.undo_document(&self.original).await
        } else if let Some(proposed) = self.target.as_deref() {
            manager.save_document(&self.original, proposed).await
        } else {
            return Err(SystemOpsError::Validation("missing module review".into()));
        }?;
        verify(self.target.as_deref(), actual.exists(), actual.text())
    }
}

fn verify(expected: Option<&str>, exists: bool, text: &str) -> Result<(), SystemOpsError> {
    if expected.is_some() == exists && expected.unwrap_or_default() == text {
        Ok(())
    } else {
        Err(SystemOpsError::CommandFailed(
            "config-readback-failed".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_keeps_missing_distinct_from_empty_or_outdated_files() {
        for failure in [
            verify(None, true, ""),
            verify(Some(""), false, ""),
            verify(Some("snd"), true, "snd\n"),
        ] {
            assert!(
                matches!(failure, Err(SystemOpsError::CommandFailed(code)) if code=="config-readback-failed")
            );
        }
        assert!(verify(None, false, "").is_ok());
        assert!(verify(Some("snd\n"), true, "snd\n").is_ok());
    }
}
