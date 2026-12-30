//! Immutable workspace reviews. Only a current, active catalog leaf may
//! become a change. Expose typed before/after rows to GTK without revealing
//! arbitrary surrounding commands, comments or environment variables.

use super::{
    NamedWorkspaceSpec as Item, Row,
    document::{self, Diff, Document},
};
use crate::niri::{
    NiriClient,
    managed_leaf::{self, Edit},
};
use crate::system_ops::{ConfigDocument, ConfigFilesManager, SystemOpsError as Error};
use std::collections::HashSet;

pub struct Review {
    source: ConfigDocument,
    document: Document,
    external: Option<HashSet<String>>,
    inverse: Option<Diff>,
}

pub struct Change {
    edit: Edit,
    diff: Diff,
    undo: bool,
}

impl Review {
    /// A worker may still show existing workspace rows from an inactive
    /// fragment, while the text editor remains available to repair it.
    pub fn load(manager: &ConfigFilesManager) -> Result<Self, Error> {
        Self::from_source(manager.open_document("niri.workspaces")?)
    }

    fn from_source(source: ConfigDocument) -> Result<Self, Error> {
        let document = Document::parse(source.text())?;
        let mut names = HashSet::new();
        let external = managed_leaf::siblings(&source, |text| {
            names.extend(
                document::declared(text)?
                    .into_iter()
                    .map(|name| name.to_ascii_lowercase()),
            );
            Ok(())
        })
        .ok()
        .map(|()| names);
        let inverse = source
            .undo_text()
            .and_then(|old| document.inverse(source.text(), old.unwrap_or(""), external.as_ref()?));
        Ok(Self {
            source,
            document,
            external,
            inverse,
        })
    }

    pub fn rows(&self) -> &[Row] {
        &self.document.rows
    }
    pub fn editable(&self) -> bool {
        self.external.is_some() && !self.source.entry().read_only
    }
    pub fn can_undo(&self) -> bool {
        self.editable() && self.inverse.is_some()
    }

    /// None for the row appends one new workspace. None for its replacement
    /// deletes exactly one generated row. No write until the dialog accepts.
    pub async fn prepare(
        &self,
        manager: &ConfigFilesManager,
        index: Option<usize>,
        replacement: Option<Item>,
    ) -> Result<Change, Error> {
        let external = self
            .external
            .as_ref()
            .ok_or_else(|| Error::Validation("workspace-inactive".into()))?;
        let (text, diff) = self
            .document
            .patch(self.source.text(), index, replacement, external)?;
        let edit = Edit::new(&self.source, Some(text));
        edit.validate(manager).await?;
        Ok(Change {
            edit,
            diff,
            undo: false,
        })
    }

    pub async fn prepare_undo(&self, manager: &ConfigFilesManager) -> Result<Change, Error> {
        let diff = self
            .inverse
            .clone()
            .ok_or_else(|| Error::Validation("workspace-inverse".into()))?;
        let edit = Edit::new(&self.source, None);
        edit.validate(manager).await?;
        Ok(Change {
            edit,
            diff,
            undo: true,
        })
    }
}

impl Change {
    pub fn before(&self) -> Option<&Item> {
        self.diff.before.as_ref()
    }
    pub fn after(&self) -> Option<&Item> {
        self.diff.after.as_ref()
    }
    pub fn undoing(&self) -> bool {
        self.undo
    }

    pub fn linked_destination(&self) -> Option<std::path::PathBuf> {
        self.edit.linked_destination()
    }

    pub fn removes_file(&self) -> bool {
        self.edit.removes_file()
    }

    pub async fn apply(
        self,
        manager: &ConfigFilesManager,
        session: Option<&NiriClient>,
    ) -> Result<(Review, bool), Error> {
        let (source, reloaded) = self.edit.apply(manager, session).await?;
        Review::from_source(source)
            .map(|view| (view, reloaded))
            .map_err(|_| Error::CommandFailed("config-readback-failed".into()))
    }
}
