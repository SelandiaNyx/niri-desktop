//! Persist one validated boot fragment through the same document as the
//! raw editor. Includes the original line endings and all comments. This
//! path never loads sysctl or runs tmpfiles on a running system.

use super::{Change, Edit, Field, Group, Issue, Review, Target, translate};
use crate::system_ops::{ConfigDocument, ConfigFilesManager};
use niridesk_config::memory::Fragment;

#[derive(Clone)]
pub(super) struct Startup {
    group: Group,
    undoable: bool,
    doc: ConfigDocument,
    values: Vec<(Field, String)>,
}

impl Startup {
    pub fn open(group: Group) -> Result<Self, Issue> {
        let doc = ConfigFilesManager::from_default_paths()
            .open_document(group.target().id())
            .map_err(|_| Issue::Unavailable)?;
        Self::from_document(group, doc)
    }
    pub(super) fn from_document(group: Group, doc: ConfigDocument) -> Result<Self, Issue> {
        if doc.entry().id != group.target().id() {
            return Err(Issue::Invalid);
        }
        let fragment = Fragment::parse(group, doc.text()).map_err(|_| Issue::Unsupported)?;
        let values = group
            .fields()
            .iter()
            .filter_map(|&field| Some((field, fragment.value(field)?.to_owned())))
            .collect();
        // The UI queries availability on each keystroke. Reconstruct
        // the inverse only once on the worker that opened the document.
        let undoable = doc.can_undo()
            && preview(
                group,
                doc.exists().then(|| doc.text()),
                doc.undo_text(),
                None,
            )
            .is_ok();
        Ok(Self {
            group,
            doc,
            values,
            undoable,
        })
    }
    pub fn get(&self, field: Field) -> Option<&str> {
        self.values
            .iter()
            .find(|(f, _)| *f == field)
            .map(|(_, v)| v.as_str())
    }
    pub fn read_only(&self) -> bool {
        self.doc.entry().read_only
    }
    pub fn can_undo(&self) -> bool {
        self.undoable
    }

    pub async fn plan(&self, edit: Option<&Edit>) -> Result<Review, Issue> {
        let (desired, changes) = preview(
            self.group,
            self.doc.exists().then(|| self.doc.text()),
            self.doc.undo_text(),
            edit,
        )?;
        let manager = ConfigFilesManager::from_default_paths();
        if edit.is_none() {
            manager.validate_undo_document(&self.doc).await
        } else {
            manager
                .validate_document(&self.doc, desired.as_deref().ok_or(Issue::Invalid)?)
                .await
        }
        .map_err(translate)?;
        Ok(Review {
            target: Target::Startup(Plan {
                doc: self.doc.clone(),
                desired,
            }),
            changes,
            undo: edit.is_none(),
        })
    }
}

pub(super) fn preview(
    group: Group,
    old: Option<&str>,
    undo: Option<Option<&str>>,
    edit: Option<&Edit>,
) -> Result<(Option<String>, Vec<Change>), Issue> {
    let from = Fragment::parse(group, old.unwrap_or_default()).map_err(|_| Issue::Unsupported)?;
    let desired = match edit {
        Some(edit) => Some(from.patch(edit).map_err(|_| Issue::Invalid)?),
        None => undo.ok_or(Issue::NoUndo)?.map(str::to_owned),
    };
    if old == desired.as_deref() {
        return Err(Issue::NoChange);
    }
    let to = Fragment::parse(group, desired.as_deref().unwrap_or_default())
        .map_err(|_| Issue::Unsupported)?;
    let mut changes = Vec::new();
    for &field in group.fields() {
        let before = from.value(field);
        let after = to.value(field);
        if before != after {
            changes.push(Change {
                field,
                before: before.map(str::to_owned),
                after: after.map(str::to_owned),
            });
        }
    }
    // A raw edit may have touched comments or unrelated formatting. If a
    // value-only preview can't explain every changed byte, keep its undo
    // in the raw editor. In particular, never silently erase new comments.
    if changes.is_empty()
        || (edit.is_none()
            && !is_structured_undo(group, &from, &to, old, desired.as_deref(), &changes))
    {
        return Err(Issue::Unsupported);
    }
    Ok((desired, changes))
}

fn is_structured_undo(
    group: Group,
    from: &Fragment<'_>,
    to: &Fragment<'_>,
    old: Option<&str>,
    desired: Option<&str>,
    changes: &[Change],
) -> bool {
    // Replay the original forward edit on its backup. Only a byte-for-byte
    // reconstruction can be summarized as field changes, including creation.
    if desired.is_none() && old.is_none() {
        return false;
    }
    let Ok(edit) = Edit::new(
        group,
        changes
            .iter()
            .filter_map(|c| Some((c.field, from.value(c.field)?))),
    ) else {
        return false;
    };
    to.patch(&edit)
        .is_ok_and(|rebuilt| Some(rebuilt.as_str()) == old)
}

pub(super) struct Plan {
    doc: ConfigDocument,
    desired: Option<String>,
}
impl Plan {
    pub fn removes_file(&self) -> bool {
        self.desired.is_none()
    }
    pub async fn apply(self, undo: bool) -> Result<(), Issue> {
        let manager = ConfigFilesManager::from_default_paths();
        let doc = if undo {
            manager.undo_document(&self.doc).await
        } else {
            manager
                .save_document(&self.doc, self.desired.as_deref().ok_or(Issue::Invalid)?)
                .await
        }
        .map_err(translate)?;
        if doc.exists().then(|| doc.text()) != self.desired.as_deref() {
            return Err(Issue::Unverified);
        }
        Ok(())
    }
}
