//! Bind narrow input and desktop edits to the raw editor's document.
//! One catalog ID, one verified leaf, one history. No fallback to another
//! file, guessed active graph, or second journal. Use on workers only.

use crate::niri::{NiriClient, managed_leaf};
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

fn protected() -> SystemOpsError {
    io::Error::from(ErrorKind::PermissionDenied).into()
}

#[derive(Clone)]
pub(crate) struct Document {
    manager: ConfigFilesManager,
    original: ConfigDocument,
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
            change: managed_leaf::Edit::new(&self.original, proposal),
            doc: self,
        }
    }
}

/// The caller has already proved that the inverse belongs to its own field
/// set. None means "use this document's exact receipt", never "delete".
pub(crate) struct Edit {
    pub doc: Document,
    change: managed_leaf::Edit,
}

impl Edit {
    pub async fn validate(&self) -> Result<(), SystemOpsError> {
        self.change.validate(&self.doc.manager).await
    }
    pub async fn apply(self) -> Result<(), SystemOpsError> {
        self.apply_observing(None).await.map(drop)
    }
    pub async fn apply_observing(
        self,
        client: Option<&NiriClient>,
    ) -> Result<bool, SystemOpsError> {
        // The event stream is passive. A timeout cannot reinstate old
        // settings or turn a successful disk write into a second save.
        self.change
            .apply(&self.doc.manager, client)
            .await
            .map(|(_, observed)| observed)
    }
}
