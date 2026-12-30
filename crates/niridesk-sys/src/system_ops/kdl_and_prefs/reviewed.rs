//! Bind narrow input and desktop edits to the raw editor's document.
//! One catalog ID, one verified leaf, one history. No fallback to another
//! file, guessed active graph, or second journal. Use on workers only.

use crate::system_ops::{ConfigDocument, ConfigFilesManager, SystemOpsError};
use std::{
    io::{self, ErrorKind},
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Leaf {
    Input,
    Desktop,
}

impl Leaf {
    pub fn id(self) -> &'static str {
        match self {
            Self::Input => "niri.input",
            Self::Desktop => "niri.desktop_settings",
        }
    }
    pub fn relative(self) -> &'static str {
        match self {
            Self::Input => "conf/input.kdl",
            Self::Desktop => "conf/desktop-settings.kdl",
        }
    }
}

fn stale() -> SystemOpsError {
    io::Error::from(ErrorKind::AlreadyExists).into()
}
fn protected() -> SystemOpsError {
    io::Error::from(ErrorKind::PermissionDenied).into()
}

#[derive(Clone)]
pub(crate) struct Document {
    manager: ConfigFilesManager,
    original: ConfigDocument,
    leaf: Leaf,
    source: Option<PathBuf>,
}

impl Document {
    pub fn open(manager: &ConfigFilesManager, leaf: Leaf) -> Result<Self, SystemOpsError> {
        let doc = manager.open_document(leaf.id())?;
        let (tree, relative) = doc.niri_leaf().ok_or_else(protected)?;
        if doc.entry().read_only || relative != Path::new(leaf.relative()) {
            return Err(protected());
        }
        let active = tree.canonical().join(relative);
        let catalog = manager.niri_dir().join(relative);
        if doc.entry().path != catalog && doc.entry().path != active {
            return Err(protected());
        }
        let source = (active != catalog).then_some(active);
        Ok(Self {
            manager: manager.clone(),
            original: doc,
            leaf,
            source,
        })
    }
    pub fn text(&self) -> Option<&str> {
        self.original.exists().then(|| self.original.text())
    }
    pub fn undo_text(&self) -> Option<Option<&str>> {
        self.original.undo_text()
    }
    pub fn linked(&self) -> Option<&Path> {
        self.source.as_deref()
    }
    pub fn proposed(self, proposal: Option<String>) -> Edit {
        Edit {
            doc: self,
            proposal,
        }
    }
}

/// The caller has already proved that the inverse belongs to its own field
/// set. None means "use this document's exact receipt", never "delete".
pub(crate) struct Edit {
    pub doc: Document,
    proposal: Option<String>,
}

impl Edit {
    pub async fn validate(&self) -> Result<(), SystemOpsError> {
        let Document {
            manager, original, ..
        } = &self.doc;
        match &self.proposal {
            Some(text) => manager.validate_document(original, text).await,
            None => manager.validate_undo_document(original).await,
        }
    }
    pub async fn apply(self) -> Result<Document, SystemOpsError> {
        let Document {
            manager,
            original,
            leaf,
            ..
        } = self.doc;
        let after = match self.proposal {
            Some(text) => manager.save_document(&original, &text).await?,
            None => manager.undo_document(&original).await?,
        };
        // The transaction validated the include graph under its lock.
        // A later change before projection must not acquire our undo badge.
        let readback = Document::open(&manager, leaf)?;
        if !after.same_revision(&readback.original) {
            return Err(stale());
        }
        Ok(readback)
    }
}
