//! Raw Studio KDL reviews. Compare the proposed include graph with the
//! document shown to the user and pin both sets of dependencies. Reuse the
//! single-file receipt, installation lock and passive watcher used by the
//! structured editors. An explicit raw review may repair a broken document,
//! add an owned include or edit a dormant file. Never apply display output
//! changes without the dedicated display trial.

mod effects;
mod graph;
#[cfg(test)]
mod tests;

use super::{NiriClient, includes::CONFIG, managed_leaf::Edit, validate_niri_config};
use crate::system_ops::{ConfigCategory, ConfigDocument, ConfigFilesManager, SystemOpsError};
pub(crate) use graph::Graph;
use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

/// The UI can offer the guarded display panel for this specific refusal.
/// The code contains no paths, source text or validator diagnostics.
pub fn requires_display_trial(err: &SystemOpsError) -> bool {
    matches!(err,SystemOpsError::Validation(reason) if reason=="niri-display-trial-required")
}

fn failed() -> SystemOpsError {
    SystemOpsError::Validation("Niri validation failed".into())
}
fn stale() -> SystemOpsError {
    SystemOpsError::Io(io::ErrorKind::AlreadyExists.into())
}

fn display_trial() -> SystemOpsError {
    SystemOpsError::Validation("niri-display-trial-required".into())
}

pub(crate) fn guard_leaf(before: &str, after: Option<&str>) -> Result<(), SystemOpsError> {
    let current = effects::leaf_outputs(before).map_err(|_| failed())?;
    let proposed = effects::leaf_outputs(after.unwrap_or_default()).map_err(|_| failed())?;
    if current != proposed {
        return Err(display_trial());
    }
    Ok(())
}

/// Flags only. Do not let the launcher, index or notifications display
/// arguments parsed from this or a newly included file.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Warning {
    pub references: bool,
    pub actions: bool,
    pub startup: bool,
    pub locked: bool,
}

impl Warning {
    pub fn requires_confirmation(self) -> bool {
        self.references || self.actions || self.locked || self.startup
    }
}

pub(crate) struct Plan {
    before: Graph,
    after: Graph,
    proposed: Option<String>,
}

impl Plan {
    pub(crate) fn capture(
        manager: &ConfigFilesManager,
        doc: &ConfigDocument,
        proposed: Option<&str>,
    ) -> Result<Arc<Self>, SystemOpsError> {
        if doc.entry().category != ConfigCategory::NiriModules || doc.entry().read_only {
            return Err(failed());
        }
        let path = &doc.entry().path;
        let root = manager.niri_dir().join(CONFIG);
        let before =
            Graph::before(&root, path, doc.exists().then(|| doc.text())).map_err(|_| failed())?;
        let after = Graph::after(&root, path, proposed).map_err(|_| failed())?;
        if before.effects.outputs != after.effects.outputs {
            return Err(display_trial());
        }
        let plan = Self {
            before,
            after,
            proposed: proposed.map(str::to_owned),
        };
        plan.verify().map_err(|_| stale())?;
        Ok(Arc::new(plan))
    }

    pub(crate) fn verify(&self) -> io::Result<()> {
        self.before.verify()?;
        self.after.verify()
    }

    pub(crate) async fn validate(
        self: &Arc<Self>,
        content: Option<&str>,
    ) -> Result<(), SystemOpsError> {
        if self.proposed.as_deref() != content {
            return Err(stale());
        }
        self.verify().map_err(|_| stale())?;
        let data = self.clone();
        let stage = tokio::task::spawn_blocking(move || data.after.stage(data.proposed.as_deref()))
            .await
            .map_err(|_| failed())?
            .map_err(|_| failed())?;
        // A dormant module has to pass its own parse. Checking only the
        // root would accept arbitrary bytes in a file not currently loaded.
        if !self.after.active && self.proposed.is_some() {
            validate_niri_config(stage.0.join(self.after.target()))
                .await
                .map_err(|_| failed())?;
        }
        validate_niri_config(stage.0.join(CONFIG))
            .await
            .map_err(|_| failed())?;
        self.verify().map_err(|_| stale())
    }
}

/// Single-use capability for a reviewed source and proposal. None selects
/// the original verified inverse, including an undo that restores absence.
pub struct Review {
    edit: Edit,
    plan: Arc<Plan>,
    destination: Option<PathBuf>,
    warning: Warning,
}

impl Review {
    pub async fn prepare(
        manager: &ConfigFilesManager,
        doc: &ConfigDocument,
        proposal: Option<String>,
    ) -> Result<Self, SystemOpsError> {
        let after = match &proposal {
            Some(text) => Some(text.as_str()),
            None => doc.undo_text().ok_or_else(stale)?,
        };
        // Check the old revision *before* interpreting includes. A changed
        // sibling or moved link is a conflict, not an invalid user draft.
        let fresh = manager.open_document(&doc.entry().id)?;
        if !doc.same_revision(&fresh) {
            return Err(stale());
        }
        let plan = Plan::capture(manager, doc, after)?;
        let installed = plan.after.installed();
        let destination = (installed != doc.entry().path).then_some(installed);
        let pinned = doc.pin_raw(plan.clone());
        // Compare the potentially large node lists on this worker only.
        let warning = plan.after.effects.warning(&plan.before.effects);
        let edit = Edit::new(&pinned, proposal);
        edit.validate(manager).await?;
        Ok(Self {
            edit,
            plan,
            destination,
            warning,
        })
    }

    pub fn linked_destination(&self) -> Option<&Path> {
        self.destination.as_deref()
    }
    pub fn included(&self) -> bool {
        self.plan.after.active
    }
    pub fn warning(&self) -> Warning {
        self.warning
    }

    /// A reload event has no file identity. Observe at most once on a
    /// pinned session for included files, then recheck the exact graph.
    /// No explicit reload, retry, forced fallback or rollback is issued.
    pub async fn apply(
        self,
        manager: &ConfigFilesManager,
        client: Option<&NiriClient>,
        approved: bool,
    ) -> Result<(ConfigDocument, bool), SystemOpsError> {
        if self.warning().requires_confirmation() && !approved {
            return Err(SystemOpsError::PermissionDenied(
                "niri-review-required".into(),
            ));
        }
        let client = if self.included() { client } else { None };
        let result = self.edit.apply(manager, client).await?;
        self.plan
            .verify()
            .map_err(|_| SystemOpsError::CommandFailed("config-readback-failed".into()))?;
        Ok(result)
    }
}
