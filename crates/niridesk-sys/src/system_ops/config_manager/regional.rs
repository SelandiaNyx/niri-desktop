//! Structured system-language and virtual-console reviews. The raw editor
//! opens the same documents and history. Loading runs on a worker, never
//! contacts localed, and never changes an active keyboard or login session.

use super::{ConfigDocument, ConfigFilesManager, SystemOpsError};
use crate::fs_safe;
pub use niridesk_config::regional::{Field, Issue};
use niridesk_config::{
    SystemTarget,
    proof::Operation,
    regional::{self, Context, Settings},
};
use std::path::Path;

#[derive(Clone)]
pub struct Review {
    file: ConfigDocument,
    target: SystemTarget,
    settings: Settings,
}

/// The bytes and undo capability stay inside this handle. UI controls
/// can display the one permitted delta but cannot redirect a confirmed edit.
#[derive(Clone)]
pub struct Change {
    file: ConfigDocument,
    field: Field,
    old: Option<String>,
    new: Option<String>,
    action: Action,
}

#[derive(Clone)]
enum Action {
    Save(String),
    Undo,
}

impl Change {
    pub fn field(&self) -> Field {
        self.field
    }
    pub fn before(&self) -> Option<&str> {
        self.old.as_deref()
    }
    pub fn after(&self) -> Option<&str> {
        self.new.as_deref()
    }
    pub fn undo(&self) -> bool {
        matches!(self.action, Action::Undo)
    }
    pub fn creates(&self) -> bool {
        !self.file.exists()
    }
    pub fn removes(&self) -> bool {
        self.undo() && self.file.undo_text() == Some(None)
    }
}

impl Review {
    fn from_file(file: ConfigDocument, target: SystemTarget) -> Result<Self, Issue> {
        let settings = regional::inspect(target, file.text())?;
        if file.0.regional.is_none() {
            return Err(Issue::Unavailable);
        }
        Ok(Self {
            file,
            target,
            settings,
        })
    }

    pub fn current(&self, field: Field) -> Option<&str> {
        self.settings.get(field)
    }
    pub fn choices(&self, field: Field) -> Result<&[String], Issue> {
        let ctx = self.file.0.regional.as_ref().ok_or(Issue::Unavailable)?;
        if field.target() != self.target {
            return Err(Issue::Unrelated);
        }
        ctx.available(field, self.current(field))?;
        if self.file.entry().read_only {
            return Err(Issue::Unavailable);
        }
        Ok(ctx.choices(field))
    }

    pub fn change(&self, field: Field, choice: Option<&str>) -> Result<Change, Issue> {
        let installed = self.choices(field)?;
        if let Some(value) = choice
            && installed
                .binary_search_by(|s| s.as_str().cmp(value))
                .is_err()
        {
            return Err(Issue::NotInstalled);
        }
        let text = regional::render(self.file.text(), field, choice)?;
        self.plan(Action::Save(text))
    }
    pub fn undo(&self) -> Option<Change> {
        self.plan(Action::Undo).ok()
    }

    fn plan(&self, action: Action) -> Result<Change, Issue> {
        let ctx = self.file.0.regional.as_ref().ok_or(Issue::Unavailable)?;
        let (operation, next) = match &action {
            Action::Undo => (
                Operation::Undo,
                self.file.undo_text().ok_or(Issue::Unavailable)?,
            ),
            Action::Save(text) => (Operation::Save, Some(text.as_str())),
        };
        let field = ctx.check(self.file.content(), next, operation)?;
        let new = regional::inspect(self.target, next.unwrap_or_default())?
            .get(field)
            .map(str::to_owned);
        Ok(Change {
            file: self.file.clone(),
            field,
            old: self.current(field).map(str::to_owned),
            new,
            action,
        })
    }
}

impl ConfigFilesManager {
    pub(super) fn regional_context(&self, target: SystemTarget) -> Option<Context> {
        let (uid, gid) = if self.etc_dir == Path::new("/etc") {
            (0, 0)
        } else {
            (
                fs_safe::effective_uid(),
                rustix::process::getegid().as_raw(),
            )
        };
        Context::observe(self.etc_dir.parent()?, uid, gid, target)
    }

    pub fn review_regional(&self, field: Field) -> Result<Review, Issue> {
        let target = field.target();
        let file = self
            .open_document(target.id())
            .map_err(|_| Issue::Unavailable)?;
        Review::from_file(file, target)
    }

    /// A successful reply is based on a fresh file and matching receipt,
    /// not on parsing the untrusted original request a second time.
    pub async fn apply_regional(&self, change: Change) -> Result<Review, SystemOpsError> {
        let after = match change.action {
            Action::Undo => self.undo_document(&change.file).await?,
            Action::Save(proposed) => self.save_document(&change.file, &proposed).await?,
        };
        Review::from_file(after, change.field.target())
            .map_err(|_| SystemOpsError::CommandFailed("config-readback-failed".into()))
    }
}

#[cfg(test)]
mod tests;
