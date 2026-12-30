//! Per-card controls over two active Niri leaves. UI code receives only
//! declarative fields. It cannot pass a file, KDL fragment or startup
//! command. The raw editor supplies graph identity, lock, backup and undo.
//! Reading/parsing and Niri validation run outside the GTK event loop.

pub(crate) mod factory;
mod fields;
mod read;
pub(crate) mod spans;
#[cfg(test)]
mod tests;
mod write;

use super::reviewed::{Document, Edit};
use crate::{
    NiriClient,
    system_ops::{ConfigFilesManager, SystemOpsError},
};
pub use fields::{Group, Key, Value, Values};
use std::{io::ErrorKind, path::Path, sync::Arc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Issue {
    Protected,
    Invalid,
    NoChange,
    NoUndo,
    Changed,
    Validation,
    Unverified,
}

impl From<SystemOpsError> for Issue {
    fn from(err: SystemOpsError) -> Self {
        match err {
            SystemOpsError::Validation(_) | SystemOpsError::Niri(_) => Self::Validation,
            SystemOpsError::PermissionDenied(_) => Self::Protected,
            SystemOpsError::Io(e) => match e.kind() {
                ErrorKind::AlreadyExists | ErrorKind::WouldBlock => Self::Changed,
                ErrorKind::PermissionDenied
                | ErrorKind::InvalidInput
                | ErrorKind::InvalidData
                | ErrorKind::NotFound => Self::Protected,
                _ => Self::Unverified,
            },
            _ => Self::Unverified,
        }
    }
}

#[derive(Clone)]
pub struct Snapshot {
    // Only small scalar values are copied by the UI. A captured include
    // graph can be much larger and must never be cloned on the GTK thread.
    doc: Arc<Document>,
    values: Values,
    group: Group,
    restore: Option<Values>,
}

impl Snapshot {
    pub async fn open(manager: &ConfigFilesManager, group: Group) -> Result<Self, Issue> {
        let manager = manager.clone();
        tokio::task::spawn_blocking(move || {
            let doc = Document::open(&manager, group.leaf())?;
            let source = doc.text().unwrap_or_default();
            let values = read::values(source, group)?;
            // A common history can hold an unrelated raw edit. Offer undo
            // only after proving the exact inverse belongs to this form.
            let restore = doc
                .undo_text()
                .and_then(|old| write::inverse(old, source, group, &values).ok());
            Ok(Self {
                doc: Arc::new(doc),
                values,
                group,
                restore,
            })
        })
        .await
        .map_err(|_| Issue::Unverified)?
    }
    pub fn get(&self, key: Key) -> Option<&Value> {
        self.values.get(&key)
    }
    pub fn group(&self) -> Group {
        self.group
    }
    pub fn values(&self) -> &Values {
        &self.values
    }
    pub fn can_review_undo(&self) -> bool {
        self.restore.is_some()
    }

    fn review(self, request: Option<Values>) -> Result<Review, Issue> {
        let Self {
            doc,
            values,
            group,
            restore,
        } = self;
        let current = doc.text().unwrap_or_default();
        let creates = doc.text().is_none() && request.is_some();
        let (proposal, next, removes) = if let Some(request) = request {
            let (mut proposal, next) = write::compose(current, group, &values, &request)?;
            if creates {
                write::mark_creation(&mut proposal, group);
            }
            (Some(proposal), next, false)
        } else {
            (
                None,
                restore.ok_or(Issue::NoUndo)?,
                doc.undo_text() == Some(None),
            )
        };
        let changes = next
            .into_iter()
            .map(|(key, to)| {
                let from = values.get(&key).ok_or(Issue::Protected)?.clone();
                Ok(Change { key, from, to })
            })
            .collect::<Result<Vec<_>, Issue>>()?;
        Ok(Review {
            group,
            creates,
            removes,
            changes,
            edit: Arc::unwrap_or_clone(doc).proposed(proposal),
        })
    }

    pub async fn prepare(self, request: Values) -> Result<Review, Issue> {
        self.prepare_inner(Some(request)).await
    }
    pub async fn recovery(self) -> Result<Review, Issue> {
        self.prepare_inner(None).await
    }
    async fn prepare_inner(self, request: Option<Values>) -> Result<Review, Issue> {
        let review = tokio::task::spawn_blocking(move || self.review(request))
            .await
            .map_err(|_| Issue::Unverified)??;
        review.edit.validate().await?;
        Ok(review)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub key: Key,
    pub from: Value,
    pub to: Value,
}

pub struct Review {
    group: Group,
    creates: bool,
    removes: bool,
    changes: Vec<Change>,
    edit: Edit,
}

impl Review {
    pub fn creates_file(&self) -> bool {
        self.creates
    }
    pub fn removes_file(&self) -> bool {
        self.removes
    }
    pub fn group(&self) -> Group {
        self.group
    }
    pub fn changes(&self) -> &[Change] {
        &self.changes
    }
    pub fn linked_destination(&self) -> Option<&Path> {
        self.edit.doc.linked()
    }
    /// True means that a reload event was observed. It cannot guarantee
    /// that another include or per-device override did not take precedence.
    pub async fn commit(self, client: Option<&NiriClient>) -> Result<bool, Issue> {
        self.edit.apply_observing(client).await.map_err(Issue::from)
    }
}
