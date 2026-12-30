//! One shortcut change binds the source, checked graph, exact before/after
//! and an optional lock-screen permission. A confirmation cannot be recycled
//! across changes or undo. No reload IPC, shortcut execution or legacy migration.

use super::{
    CUSTOM, CustomKeybindEntry as Item, Issue, LEGACY,
    chord::Reserved,
    document::{self, Diff, Document},
};
use crate::{
    niri::{NiriKeybind, includes::Tree, kdl_keybinds::Catalog, managed_leaf::Edit},
    system_ops::{ConfigDocument, ConfigFilesManager, SystemOpsError},
};
use std::path::{Path, PathBuf};

pub struct Review {
    source: ConfigDocument,
    document: Document,
    matrix: Vec<NiriKeybind>,
    keys: Reserved,
    inverse: Option<Diff>,
}

pub struct Change {
    edit: Edit,
    diff: Diff,
    undo: bool,
    legacy: bool,
    lock_authorized: bool,
}

fn issue(error: SystemOpsError) -> Issue {
    match error {
        SystemOpsError::Io(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Issue::Changed,
        SystemOpsError::CommandFailed(code) if code == "config-readback-failed" => {
            Issue::Unconfirmed
        }
        SystemOpsError::Validation(_) => Issue::Validation,
        _ => Issue::Unavailable,
    }
}

fn marked(tree: &Tree, path: &str) -> Result<bool, Issue> {
    let Some(Some(image)) = tree.members().get(Path::new(path)) else {
        return Ok(false);
    };
    Ok(document::markers(std::str::from_utf8(&image.data).map_err(|_| Issue::Format)?)?.is_some())
}

/// A missing optional slot and an unreferenced file are different. Only
/// the former is eligible. The legacy file is never used for new blocks.
fn target(tree: &Tree) -> Result<&'static str, Issue> {
    match (marked(tree, CUSTOM)?, marked(tree, LEGACY)?) {
        (true, true) => Err(Issue::Ambiguous),
        (false, true) => Ok(LEGACY),
        _ if tree.members().contains_key(Path::new(CUSTOM)) => Ok(CUSTOM),
        _ => Err(Issue::Inactive),
    }
}

impl Review {
    /// Open on a worker. An inactive or damaged leaf remains available in
    /// the text editor. Never interpret an unreadable file as an empty list.
    pub fn load(manager: &ConfigFilesManager) -> Result<Self, Issue> {
        let custom = manager.open_document("niri.custom_binds");
        if let Ok(doc) = &custom
            && let Some((tree, _)) = doc.niri_leaf()
        {
            if target(tree)? == CUSTOM {
                return Self::from_source(doc.clone());
            }
            let legacy = manager.open_document("niri.local").map_err(issue)?;
            if !legacy.niri_leaf().is_some_and(|(other, _)| other == tree) {
                return Err(Issue::Changed);
            }
            return Self::from_source(legacy);
        }
        // A legacy-only installation may have no custom slot at all.
        // Its checked graph must still prove the chosen single origin.
        let legacy = manager.open_document("niri.local").map_err(issue)?;
        Self::from_source(legacy)
    }

    fn from_source(source: ConfigDocument) -> Result<Self, Issue> {
        let (tree, leaf) = source.niri_leaf().ok_or(Issue::Inactive)?;
        if source.entry().read_only || leaf != Path::new(target(tree)?) {
            return Err(Issue::Inactive);
        }
        let document = Document::parse(source.text())?;
        let catalog = Catalog::read(tree).map_err(|_| Issue::Format)?;
        let keys = Reserved::new(&catalog, |row| {
            (row.source_file == leaf && row.category != "recent-windows")
                .then(|| document.owner(row.line, &row.chord))
                .flatten()
        })?;
        let inverse = source
            .undo_text()
            .and_then(|old| document.inverse(source.text(), old.unwrap_or("")))
            .filter(|diff| {
                keys.check(diff.index, diff.after.as_ref().map(|i| i.chord.as_str()))
                    .is_ok()
            });
        Ok(Self {
            source,
            document,
            matrix: catalog.entries,
            keys,
            inverse,
        })
    }

    pub fn rows(&self) -> impl ExactSizeIterator<Item = &Item> {
        self.document.items()
    }
    pub fn matrix(&self) -> &[NiriKeybind] {
        &self.matrix
    }
    pub fn legacy(&self) -> bool {
        self.source.entry().id == "niri.local"
    }
    pub fn can_undo(&self) -> bool {
        self.inverse.is_some()
    }

    /// Used both by the worker behind the live field hint and immediately
    /// before staging. No normalized name ever chooses which row to edit.
    pub fn check_chord(&self, index: Option<usize>, name: &str) -> Result<(), Issue> {
        if index.is_some_and(|i| i >= self.rows().len()) {
            return Err(Issue::Changed);
        }
        self.keys.check(index, Some(name))
    }

    pub async fn prepare(
        &self,
        manager: &ConfigFilesManager,
        index: Option<usize>,
        incoming: Option<Item>,
    ) -> Result<Change, Issue> {
        self.keys
            .check(index, incoming.as_ref().map(|i| i.chord.as_str()))?;
        let (text, diff) = self.document.patch(self.source.text(), index, incoming)?;
        self.validate(manager, Some(text), diff).await
    }

    pub async fn prepare_undo(&self, manager: &ConfigFilesManager) -> Result<Change, Issue> {
        let diff = self.inverse.clone().ok_or(Issue::NoUndo)?;
        self.keys
            .check(diff.index, diff.after.as_ref().map(|i| i.chord.as_str()))?;
        self.validate(manager, None, diff).await
    }

    async fn validate(
        &self,
        manager: &ConfigFilesManager,
        proposal: Option<String>,
        diff: Diff,
    ) -> Result<Change, Issue> {
        let undo = proposal.is_none();
        let edit = Edit::new(&self.source, proposal);
        edit.validate(manager).await.map_err(issue)?;
        Ok(Change {
            edit,
            diff,
            undo,
            legacy: self.legacy(),
            lock_authorized: false,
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
    pub fn legacy(&self) -> bool {
        self.legacy
    }
    pub fn linked_destination(&self) -> Option<PathBuf> {
        self.edit.linked_destination()
    }
    pub fn removes_file(&self) -> bool {
        self.edit.removes_file()
    }

    /// Newly executable code, changed arguments, or a different shortcut
    /// can all widen lock-screen exposure, including when restoring history.
    pub fn requires_locked_consent(&self) -> bool {
        self.after().is_some_and(|item| {
            item.allow_when_locked
                && self.before().is_none_or(|old| {
                    !old.allow_when_locked || old.command != item.command || old.chord != item.chord
                })
        })
    }

    /// Only the separate destructive action in the second dialog calls this.
    pub fn confirm_locked_execution(mut self) -> Self {
        self.lock_authorized = true;
        self
    }

    pub async fn apply(self, manager: &ConfigFilesManager) -> Result<Review, Issue> {
        if self.requires_locked_consent() && !self.lock_authorized {
            return Err(Issue::Locked);
        }
        let (saved, _) = self.edit.apply(manager, None).await.map_err(issue)?;
        Review::from_source(saved).map_err(|_| Issue::Unconfirmed)
    }
}
